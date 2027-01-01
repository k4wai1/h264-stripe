use crate::Result;

/// Convierte EBSP (con bytes de emulación 0x03) a RBSP.
pub fn ebsp_to_rbsp(ebsp: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(ebsp.len());
    let mut zeros = 0usize;
    for &b in ebsp {
        if zeros >= 2 && b == 0x03 {
            zeros = 0;
            continue;
        }
        out.push(b);
        if b == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
    }
    Ok(out)
}

/// Convierte RBSP a EBSP insertando 0x03 cuando aparecen dos ceros seguidos
/// y el siguiente byte RBSP es <= 0x03.
pub fn rbsp_to_ebsp(rbsp: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(rbsp.len() + rbsp.len() / 8 + 4);
    let mut zeros = 0usize;
    for &b in rbsp {
        if zeros >= 2 && b <= 0x03 {
            out.push(0x03);
            zeros = 0;
        }
        out.push(b);
        if b == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(rbsp: &[u8]) {
        let ebsp = rbsp_to_ebsp(rbsp).unwrap();
        let back = ebsp_to_rbsp(&ebsp).unwrap();
        assert_eq!(back, rbsp, "rbsp={rbsp:02x?} ebsp={ebsp:02x?} back={back:02x?}");
    }

    #[test]
    fn limit_sequences() {
        roundtrip(&[0x00, 0x00, 0x00]);
        roundtrip(&[0x00, 0x00, 0x01]);
        roundtrip(&[0x00, 0x00, 0x02]);
        roundtrip(&[0x00, 0x00, 0x03]);
        roundtrip(&[0x00, 0x00, 0x00, 0x00]);
        roundtrip(&[0x00, 0x00, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn emulation_byte_is_inserted() {
        assert_eq!(
            rbsp_to_ebsp(&[0x00, 0x00, 0x01]).unwrap(),
            vec![0x00, 0x00, 0x03, 0x01]
        );
        assert_eq!(
            rbsp_to_ebsp(&[0x00, 0x00, 0x03]).unwrap(),
            vec![0x00, 0x00, 0x03, 0x03]
        );
        assert_eq!(
            ebsp_to_rbsp(&[0x00, 0x00, 0x03, 0x00, 0x00]).unwrap(),
            vec![0x00, 0x00, 0x00, 0x00]
        );
    }

    #[test]
    fn header_payload_boundary_emulation() {
        let mut rbsp = vec![0x65, 0x88, 0x00, 0x00];
        let payload = [0x01u8, 0x02, 0x03, 0x00, 0x00, 0x01];
        rbsp.extend_from_slice(&payload);
        let ebsp = rbsp_to_ebsp(&rbsp).unwrap();
        assert!(ebsp.windows(4).any(|w| w == [0x00, 0x00, 0x03, 0x01]));
        assert_eq!(ebsp_to_rbsp(&ebsp).unwrap(), rbsp);
    }
}
