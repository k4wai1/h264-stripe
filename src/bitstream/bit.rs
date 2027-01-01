use crate::Result;

pub struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    pub fn bit_pos(&self) -> usize {
        self.bit_pos
    }

    pub fn bits_left(&self) -> usize {
        self.data.len() * 8 - self.bit_pos
    }

    pub fn byte_aligned(&self) -> bool {
        self.bit_pos % 8 == 0
    }

    fn bit_at(&self, pos: usize) -> u32 {
        ((self.data[pos / 8] >> (7 - (pos % 8))) & 1) as u32
    }

    pub fn read_bit(&mut self) -> Result<u32> {
        if self.bit_pos >= self.data.len() * 8 {
            return Err("bitstream: fin de datos inesperado".into());
        }
        let v = self.bit_at(self.bit_pos);
        self.bit_pos += 1;
        Ok(v)
    }

    pub fn read_bits(&mut self, n: u32) -> Result<u32> {
        if n > 32 {
            return Err(format!("bitstream: lectura de {n} bits no soportada"));
        }
        if self.bits_left() < n as usize {
            return Err("bitstream: fin de datos leyendo bits".into());
        }
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.read_bit()?;
        }
        Ok(v)
    }

    pub fn read_ue(&mut self) -> Result<u32> {
        let mut zeros = 0u32;
        while self.read_bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return Err("bitstream: Exp-Golomb ue demasiado grande".into());
            }
        }
        if zeros == 0 {
            return Ok(0);
        }
        let suffix = self.read_bits(zeros)? as u64;
        let val = ((1u64 << zeros) - 1) + suffix;
        if val > u32::MAX as u64 {
            return Err("bitstream: ue desborda u32".into());
        }
        Ok(val as u32)
    }

    pub fn read_se(&mut self) -> Result<i32> {
        let code = self.read_ue()?;
        if code % 2 == 1 {
            Ok(((code + 1) / 2) as i32)
        } else {
            Ok(-((code / 2) as i32))
        }
    }

    pub fn more_rbsp_data(&self) -> bool {
        if self.bits_left() == 0 {
            return false;
        }
        let total = self.data.len() * 8;
        let mut pos = total;
        while pos > self.bit_pos {
            pos -= 1;
            if self.bit_at(pos) == 1 {
                return self.bit_pos < pos;
            }
        }
        false
    }
}

pub struct BitWriter {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitWriter {
    pub fn new() -> Self {
        Self { bytes: Vec::new(), bit_len: 0 }
    }

    pub fn bit_len(&self) -> usize {
        self.bit_len
    }

    pub fn byte_aligned(&self) -> bool {
        self.bit_len % 8 == 0
    }

    pub fn write_bit(&mut self, bit: u32) {
        let idx = self.bit_len / 8;
        if idx >= self.bytes.len() {
            self.bytes.push(0);
        }
        if bit & 1 == 1 {
            self.bytes[idx] |= 1 << (7 - (self.bit_len % 8));
        }
        self.bit_len += 1;
    }

    pub fn write_bits(&mut self, value: u32, n: u32) {
        for i in (0..n).rev() {
            self.write_bit((value >> i) & 1);
        }
    }

    pub fn write_ue(&mut self, value: u32) {
        let code = value as u64 + 1;
        let bits = 64 - code.leading_zeros();
        for _ in 0..(bits - 1) {
            self.write_bit(0);
        }
        for i in (0..bits).rev() {
            self.write_bit(((code >> i) & 1) as u32);
        }
    }

    pub fn write_se(&mut self, value: i32) {
        let code: u64 = if value > 0 {
            2 * value as u64 - 1
        } else {
            2 * (-(value as i64)) as u64
        };
        self.write_ue(code as u32);
    }

    pub fn write_cabac_alignment(&mut self) {
        while !self.byte_aligned() {
            self.write_bit(1);
        }
    }

    pub fn append_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        if !self.byte_aligned() {
            return Err("BitWriter: append_bytes requiere alineación de byte".into());
        }
        self.bytes.extend_from_slice(bytes);
        self.bit_len += bytes.len() * 8;
        Ok(())
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl Default for BitWriter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ue_roundtrip() {
        let values = [0u32, 1, 2, 3, 4, 5, 7, 8, 15, 16, 31, 255, 65535, 1_000_000];
        let mut w = BitWriter::new();
        for &v in &values {
            w.write_ue(v);
        }
        let mut buf = w.into_bytes();
        buf.push(0x80);
        let mut r = BitReader::new(&buf);
        for &v in &values {
            assert_eq!(r.read_ue().unwrap(), v);
        }
    }

    #[test]
    fn se_roundtrip() {
        let values = [0i32, 1, -1, 2, -2, 3, -3, 127, -127, 32767, -32767];
        let mut w = BitWriter::new();
        for &v in &values {
            w.write_se(v);
        }
        let mut buf = w.into_bytes();
        buf.push(0x80);
        let mut r = BitReader::new(&buf);
        for &v in &values {
            assert_eq!(r.read_se().unwrap(), v);
        }
    }

    #[test]
    fn bits_and_alignment() {
        let mut w = BitWriter::new();
        w.write_bits(0b101, 3);
        w.write_cabac_alignment();
        assert!(w.byte_aligned());
        w.write_bits(0xff, 8);
        let buf = w.into_bytes();
        let mut r = BitReader::new(&buf);
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
        for _ in 0..5 {
            assert_eq!(r.read_bit().unwrap(), 1);
        }
        assert_eq!(r.read_bits(8).unwrap(), 0xff);
    }

    #[test]
    fn more_rbsp_data_detects_stop_bit() {
        let data = [0b1010_1000u8];
        let mut r = BitReader::new(&data);
        assert!(r.more_rbsp_data());
        let _ = r.read_bits(4).unwrap();
        assert!(!r.more_rbsp_data());
    }
}
