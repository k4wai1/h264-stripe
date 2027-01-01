use crate::bitstream::annex_b::parse_annex_b;
use crate::bitstream::pps::Pps;
use crate::bitstream::slice_header::parse_slice_header;
use crate::bitstream::sps::Sps;
use crate::Result;
use std::io::{self, Read, Seek, SeekFrom, Write};

pub const FLV_HEADER_LEN: usize = 9;
pub const FLV_TAG_HEADER_LEN: usize = 11;
pub const FLV_TAG_AUDIO: u8 = 8;
pub const FLV_TAG_VIDEO: u8 = 9;
pub const FLV_TAG_SCRIPT: u8 = 18;
pub const FLV_MAX_TAG_DATA: usize = 0x00FF_FFFF;
pub const FLV_TIMESTAMP_MODULO: u64 = 1u64 << 32;

/// FLV v1 timestamps are a 32-bit unsigned millisecond counter split into a
/// 24-bit lower field (big-endian) plus an 8-bit ExtendedTimestamp byte.
/// Internal scheduling uses u64 ms; encoding wraps modulo 2^32 as documented
/// in the muxer report (the FLV limit is 0xFFFFFFFF ms ~= 49.71 days).
pub fn flv_timestamp_u32(ms: u64) -> u32 {
    (ms % FLV_TIMESTAMP_MODULO) as u32
}

/// DTS de vídeo en ms sin coma flotante: floor(frame_idx * 1000 / fps).
pub fn video_dts_ms(frame_idx: u64, fps: u32) -> Result<u64> {
    if fps == 0 {
        return Err("fps=0 no válido para DTS de vídeo".into());
    }
    let v = (frame_idx as u128 * 1000u128) / fps as u128;
    u64::try_from(v).map_err(|_| "DTS de vídeo desborda u64".to_string())
}

/// DTS de audio exacto sin deriva flotante:
/// floor(frame_idx * 1024 * 1000 / sample_rate).
pub fn audio_dts_ms(frame_idx: u64, sample_rate: u32) -> Result<u64> {
    if sample_rate == 0 {
        return Err("sample_rate=0 no válido para DTS de audio".into());
    }
    let v = (frame_idx as u128 * 1024u128 * 1000u128) / sample_rate as u128;
    u64::try_from(v).map_err(|_| "DTS de audio desborda u64".to_string())
}

pub struct FlvWriter<W: Write> {
    out: W,
    bytes_written: u64,
}

impl<W: Write> FlvWriter<W> {
    pub fn new(out: W) -> Self {
        Self { out, bytes_written: 0 }
    }

    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    pub fn into_inner(self) -> W {
        self.out
    }

    fn write_all_counted(&mut self, data: &[u8]) -> Result<()> {
        self.out.write_all(data).map_err(|e| format!("FLV write: {e}"))?;
        self.bytes_written = self.bytes_written.saturating_add(data.len() as u64);
        Ok(())
    }

    pub fn write_header(&mut self, has_audio: bool, has_video: bool) -> Result<()> {
        let mut flags = 0u8;
        if has_audio {
            flags |= 0x04;
        }
        if has_video {
            flags |= 0x01;
        }
        let mut hdr = [0u8; 13];
        hdr[0] = b'F';
        hdr[1] = b'L';
        hdr[2] = b'V';
        hdr[3] = 1;
        hdr[4] = flags;
        hdr[5..9].copy_from_slice(&(FLV_HEADER_LEN as u32).to_be_bytes());
        // hdr[9..13] = PreviousTagSize0 = 0.
        self.write_all_counted(&hdr)
    }

    pub fn write_tag(&mut self, tag_type: u8, timestamp_ms: u64, data: &[u8]) -> Result<()> {
        if data.len() > FLV_MAX_TAG_DATA {
            return Err(format!(
                "FLV tag demasiado grande: {} bytes (máximo {})",
                data.len(),
                FLV_MAX_TAG_DATA
            ));
        }
        let ts = flv_timestamp_u32(timestamp_ms);
        let size = data.len() as u32;
        let mut hdr = [0u8; FLV_TAG_HEADER_LEN];
        hdr[0] = tag_type;
        hdr[1] = ((size >> 16) & 0xFF) as u8;
        hdr[2] = ((size >> 8) & 0xFF) as u8;
        hdr[3] = (size & 0xFF) as u8;
        // FLV Timestamp UI24: big-endian lower 24 bits.
        hdr[4] = ((ts >> 16) & 0xFF) as u8;
        hdr[5] = ((ts >> 8) & 0xFF) as u8;
        hdr[6] = (ts & 0xFF) as u8;
        // TimestampExtended UI8: upper 8 bits.
        hdr[7] = ((ts >> 24) & 0xFF) as u8;
        // hdr[8..11] = StreamID 0.
        self.write_all_counted(&hdr)?;
        self.write_all_counted(data)?;
        let prev = (FLV_TAG_HEADER_LEN + data.len()) as u32;
        self.write_all_counted(&prev.to_be_bytes())
    }

    pub fn flush(&mut self) -> Result<()> {
        self.out.flush().map_err(|e| format!("FLV flush: {e}"))
    }
}

pub trait FlvTagSink {
    fn begin(&mut self, has_audio: bool, has_video: bool) -> Result<()>;
    fn write_tag(&mut self, tag_type: u8, timestamp_ms: u64, data: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
    fn close(&mut self) -> Result<()> {
        self.flush()
    }
    fn bytes_written(&self) -> u64;
    fn control_stats(&self) -> (u64, u64, u64) {
        (0, 0, 0)
    }
}

impl<W: Write> FlvTagSink for FlvWriter<W> {
    fn begin(&mut self, has_audio: bool, has_video: bool) -> Result<()> {
        self.write_header(has_audio, has_video)
    }
    fn write_tag(&mut self, tag_type: u8, timestamp_ms: u64, data: &[u8]) -> Result<()> {
        FlvWriter::write_tag(self, tag_type, timestamp_ms, data)
    }
    fn flush(&mut self) -> Result<()> {
        FlvWriter::flush(self)
    }
    fn bytes_written(&self) -> u64 {
        FlvWriter::bytes_written(self)
    }
}

impl<S: FlvTagSink + ?Sized> FlvTagSink for Box<S> {
    fn begin(&mut self, has_audio: bool, has_video: bool) -> Result<()> {
        (**self).begin(has_audio, has_video)
    }
    fn write_tag(&mut self, tag_type: u8, timestamp_ms: u64, data: &[u8]) -> Result<()> {
        (**self).write_tag(tag_type, timestamp_ms, data)
    }
    fn flush(&mut self) -> Result<()> {
        (**self).flush()
    }
    fn close(&mut self) -> Result<()> {
        (**self).close()
    }
    fn bytes_written(&self) -> u64 {
        (**self).bytes_written()
    }
    fn control_stats(&self) -> (u64, u64, u64) {
        (**self).control_stats()
    }
}

pub fn extract_sps_pps_nals(data: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let nals = parse_annex_b(data)?;
    let sps = nals
        .iter()
        .find(|n| n.nal_type(data) == 7)
        .ok_or("FLV: flujo sin SPS")?
        .payload(data)
        .to_vec();
    let pps = nals
        .iter()
        .find(|n| n.nal_type(data) == 8)
        .ok_or("FLV: flujo sin PPS")?
        .payload(data)
        .to_vec();
    Ok((sps, pps))
}

/// Construye AVCDecoderConfigurationRecord (ISO/IEC 14496-15) con
/// lengthSizeMinusOne=3 a partir de SPS/PPS unificados.
pub fn build_avc_decoder_configuration_record(
    sps_nal: &[u8],
    pps_nal: &[u8],
    sps: &Sps,
) -> Result<Vec<u8>> {
    if sps_nal.is_empty() || (sps_nal[0] & 0x1f) != 7 {
        return Err("avcC: SPS NAL inválido".into());
    }
    if pps_nal.is_empty() || (pps_nal[0] & 0x1f) != 8 {
        return Err("avcC: PPS NAL inválido".into());
    }
    if sps_nal.len() > u16::MAX as usize || pps_nal.len() > u16::MAX as usize {
        return Err("avcC: SPS/PPS demasiado grande".into());
    }
    let mut out = Vec::with_capacity(12 + sps_nal.len() + pps_nal.len() + 4);
    out.push(1); // configurationVersion
    out.push(sps.profile_idc);
    out.push(sps.constraint_flags);
    out.push(sps.level_idc);
    out.push(0xFF); // reserved 111111 + lengthSizeMinusOne=3
    out.push(0xE1); // reserved 111 + numOfSequenceParameterSets=1
    out.extend_from_slice(&(sps_nal.len() as u16).to_be_bytes());
    out.extend_from_slice(sps_nal);
    out.push(1); // numOfPictureParameterSets
    out.extend_from_slice(&(pps_nal.len() as u16).to_be_bytes());
    out.extend_from_slice(pps_nal);
    if matches!(sps.profile_idc, 100 | 110 | 122 | 144 | 244) {
        if sps.chroma_format_idc > 3
            || sps.bit_depth_luma_minus8 > 7
            || sps.bit_depth_chroma_minus8 > 7
        {
            return Err("avcC: parámetros High fuera de rango".into());
        }
        out.push(0xFC | (sps.chroma_format_idc as u8 & 0x03));
        out.push(0xF8 | (sps.bit_depth_luma_minus8 as u8 & 0x07));
        out.push(0xF8 | (sps.bit_depth_chroma_minus8 as u8 & 0x07));
        out.push(0); // numOfSequenceParameterSetExt
    }
    Ok(out)
}

pub const ADTS_SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdtsConfig {
    pub object_type: u8,
    pub sampling_frequency_index: u8,
    pub sample_rate: u32,
    pub channel_configuration: u8,
    pub channels: u8,
}

impl AdtsConfig {
    /// AudioSpecificConfig de 2 bytes (audioObjectType 5b, sfIndex 4b,
    /// channelConfiguration 4b, 3 bits de relleno).
    pub fn audio_specific_config(&self) -> [u8; 2] {
        let v = (((self.object_type as u16) & 0x1F) << 11)
            | (((self.sampling_frequency_index as u16) & 0x0F) << 7)
            | (((self.channel_configuration as u16) & 0x0F) << 3);
        [(v >> 8) as u8, (v & 0xFF) as u8]
    }

    pub fn sound_type_bit(&self) -> u8 {
        if self.channels == 1 { 0 } else { 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdtsHeader {
    pub config: AdtsConfig,
    pub frame_length: usize,
    pub header_len: usize,
    pub protection_absent: bool,
    pub raw_data_blocks: u8,
}

pub fn parse_adts_header(h: &[u8]) -> Result<AdtsHeader> {
    if h.len() < 7 {
        return Err("ADTS: cabecera incompleta".into());
    }
    if h[0] != 0xFF || (h[1] & 0xF0) != 0xF0 || ((h[1] >> 1) & 0x03) != 0 {
        return Err("ADTS: syncword o capa inválidos".into());
    }
    let protection_absent = (h[1] & 0x01) != 0;
    let profile = (h[2] >> 6) & 0x03;
    let sf_index = (h[2] >> 2) & 0x0F;
    let channel_cfg = ((h[2] & 0x01) << 2) | ((h[3] >> 6) & 0x03);
    let frame_length = (((h[3] & 0x03) as usize) << 11)
        | ((h[4] as usize) << 3)
        | (((h[5] >> 5) & 0x07) as usize);
    let raw_data_blocks = h[6] & 0x03;
    let sample_rate = *ADTS_SAMPLE_RATES
        .get(sf_index as usize)
        .ok_or_else(|| format!("ADTS: sampling_frequency_index={sf_index} no soportado"))?;
    let channels = match channel_cfg {
        1..=6 => channel_cfg,
        7 => 8,
        _ => return Err(format!("ADTS: channel_configuration={channel_cfg} no soportado (PCE)")),
    };
    let header_len = if protection_absent { 7 } else { 9 };
    if frame_length < header_len {
        return Err(format!(
            "ADTS: frame_length={frame_length} menor que cabecera {header_len}"
        ));
    }
    if raw_data_blocks != 0 {
        return Err(format!(
            "ADTS: number_of_raw_data_blocks={raw_data_blocks} no soportado (se asume 1024 muestras por frame)"
        ));
    }
    Ok(AdtsHeader {
        config: AdtsConfig {
            object_type: profile + 1,
            sampling_frequency_index: sf_index,
            sample_rate,
            channel_configuration: channel_cfg,
            channels,
        },
        frame_length,
        header_len,
        protection_absent,
        raw_data_blocks,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdtsFrame {
    pub config: AdtsConfig,
    pub payload: Vec<u8>,
}

/// Fuente de audio rebobinable mínima (archivo o cursor en memoria), sin
/// dependencias externas ni `unsafe`.
pub trait AudioSource: Read + Seek {}
impl<T: Read + Seek> AudioSource for T {}

pub struct AdtsReader<R: Read> {
    reader: R,
    config: Option<AdtsConfig>,
    frames_read: u64,
}

impl<R: Read> AdtsReader<R> {
    pub fn new(reader: R) -> Self {
        Self { reader, config: None, frames_read: 0 }
    }

    pub fn frames_read(&self) -> u64 {
        self.frames_read
    }

    pub fn config(&self) -> Option<AdtsConfig> {
        self.config
    }

    fn read_full(&mut self, buf: &mut [u8]) -> Result<bool> {
        let mut off = 0usize;
        while off < buf.len() {
            match self.reader.read(&mut buf[off..]) {
                Ok(0) => {
                    if off == 0 {
                        return Ok(false);
                    }
                    return Err("ADTS: archivo truncado".into());
                }
                Ok(n) => off += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("ADTS read: {e}")),
            }
        }
        Ok(true)
    }

    pub fn next_frame(&mut self) -> Result<Option<AdtsFrame>> {
        let mut hdr = [0u8; 7];
        if !self.read_full(&mut hdr)? {
            return Ok(None);
        }
        let parsed = parse_adts_header(&hdr)?;
        if let Some(cfg) = self.config {
            if cfg != parsed.config {
                return Err("ADTS: la configuración cambia entre frames".into());
            }
        } else {
            self.config = Some(parsed.config);
        }
        if parsed.header_len > 7 {
            let mut crc = [0u8; 2];
            if !self.read_full(&mut crc)? {
                return Err("ADTS: CRC truncado".into());
            }
        }
        let payload_len = parsed.frame_length - parsed.header_len;
        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 && !self.read_full(&mut payload)? {
            return Err("ADTS: payload truncado".into());
        }
        self.frames_read += 1;
        Ok(Some(AdtsFrame { config: parsed.config, payload }))
    }
}

impl<R: Read + Seek> AdtsReader<R> {
    /// Rebobina al inicio del mismo archivo/flujo. Limpia la configuración
    /// cacheada para que el siguiente `next_frame` la relea y el llamador pueda
    /// validar que el AudioSpecificConfig coincide con el inicial.
    pub fn rewind(&mut self) -> Result<()> {
        self.reader
            .seek(SeekFrom::Start(0))
            .map_err(|e| format!("ADTS seek al inicio: {e}"))?;
        self.config = None;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvccAccessUnit {
    pub is_idr: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SliceSignature {
    is_idr: bool,
    nal_ref_idc_zero: bool,
    pps_id: u32,
    frame_num: u32,
    idr_pic_id: Option<u32>,
    pic_order_cnt_lsb: Option<u32>,
    delta_pic_order_cnt_bottom: Option<i32>,
}

struct PendingAu {
    nals: Vec<Vec<u8>>,
    sig: Option<SliceSignature>,
    is_idr: bool,
}

impl PendingAu {
    fn new() -> Self {
        Self { nals: Vec::new(), sig: None, is_idr: false }
    }

    fn has_vcl(&self) -> bool {
        self.sig.is_some()
    }

    fn clear(&mut self) {
        self.nals.clear();
        self.sig = None;
        self.is_idr = false;
    }
}

fn validate_embedded_sps_pps(nal: &[u8], sps: &Sps, pps: &Pps) -> Result<()> {
    if nal.is_empty() {
        return Err("FLV: NAL vacío".into());
    }
    match nal[0] & 0x1f {
        7 => {
            let parsed = Sps::parse_nal(nal)?;
            if &parsed != sps {
                return Err("FLV: SPS embebido incompatible con SPS unificado (access unit/IDR)".into());
            }
        }
        8 => {
            let parsed = Pps::parse_nal(nal, sps)?;
            if &parsed != pps {
                return Err("FLV: PPS embebido incompatible con PPS unificado (access unit/IDR)".into());
            }
        }
        _ => {}
    }
    Ok(())
}

fn build_avcc_data(nals: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut total = 0usize;
    for n in nals {
        if n.is_empty() {
            return Err("FLV: NAL vacío en AVCC".into());
        }
        if n.len() > u32::MAX as usize {
            return Err("FLV: NAL demasiado grande para AVCC".into());
        }
        total = total
            .checked_add(4 + n.len())
            .ok_or("FLV: tamaño AVCC desborda")?;
    }
    let mut out = Vec::with_capacity(total);
    for n in nals {
        out.extend_from_slice(&(n.len() as u32).to_be_bytes());
        out.extend_from_slice(n);
    }
    Ok(out)
}

fn finalize_au(cur: &mut PendingAu, out: &mut Vec<AvccAccessUnit>) -> Result<()> {
    if cur.has_vcl() {
        let data = build_avcc_data(&cur.nals)?;
        out.push(AvccAccessUnit { is_idr: cur.is_idr, data });
    }
    cur.clear();
    Ok(())
}

/// Convierte un fragmento Annex B en access units AVCC (longitudes BE de 4
/// bytes), agrupando slices de un mismo frame y eliminando SPS/PPS/AUD.
/// Valida que cualquier SPS/PPS embebido sea idéntico al unificado.
pub fn annex_b_to_avcc_access_units(
    data: &[u8],
    sps: &Sps,
    pps: &Pps,
) -> Result<Vec<AvccAccessUnit>> {
    let nals = parse_annex_b(data)?;
    let mut out = Vec::new();
    let mut cur = PendingAu::new();
    for n in &nals {
        let nal = n.payload(data);
        if nal.is_empty() {
            return Err("FLV: NAL vacío en Annex B".into());
        }
        let t = nal[0] & 0x1f;
        match t {
            7 | 8 => {
                validate_embedded_sps_pps(nal, sps, pps)?;
                if cur.has_vcl() {
                    finalize_au(&mut cur, &mut out)?;
                }
            }
            9 => {
                // AUD: delimita access units y no se copia al payload AVCC.
                if cur.has_vcl() {
                    finalize_au(&mut cur, &mut out)?;
                } else {
                    cur.clear();
                }
            }
            1 | 5 => {
                let parsed = parse_slice_header(nal, sps, pps)?;
                let sig = SliceSignature {
                    is_idr: parsed.is_idr,
                    nal_ref_idc_zero: parsed.nal_ref_idc == 0,
                    pps_id: parsed.header.pps_id,
                    frame_num: parsed.header.frame_num,
                    idr_pic_id: parsed.header.idr_pic_id,
                    pic_order_cnt_lsb: parsed.header.pic_order_cnt_lsb,
                    delta_pic_order_cnt_bottom: parsed.header.delta_pic_order_cnt_bottom,
                };
                if cur.has_vcl() && cur.sig.as_ref() != Some(&sig) {
                    finalize_au(&mut cur, &mut out)?;
                }
                if !cur.has_vcl() {
                    cur.is_idr = parsed.is_idr;
                    cur.sig = Some(sig);
                }
                cur.nals.push(nal.to_vec());
            }
            _ => {
                // Otros no-VCL (SEI, filler...): tras una VCL se consideran
                // prefijo del siguiente access unit.
                if cur.has_vcl() {
                    finalize_au(&mut cur, &mut out)?;
                }
                cur.nals.push(nal.to_vec());
            }
        }
    }
    if cur.has_vcl() {
        finalize_au(&mut cur, &mut out)?;
    }
    Ok(out)
}

pub fn build_avc_sequence_header_tag(avcc: &[u8]) -> Vec<u8> {
    let mut d = Vec::with_capacity(5 + avcc.len());
    // FrameType=1 keyframe, CodecID=7 AVC; AVCPacketType=0; CompositionTime=0.
    d.extend_from_slice(&[0x17, 0x00, 0x00, 0x00, 0x00]);
    d.extend_from_slice(avcc);
    d
}

pub fn build_avc_nalu_tag(is_idr: bool, avcc_payload: &[u8]) -> Result<Vec<u8>> {
    if avcc_payload.len() + 5 > FLV_MAX_TAG_DATA {
        return Err(format!(
            "FLV: tag de vídeo demasiado grande ({} bytes)",
            avcc_payload.len() + 5
        ));
    }
    let mut d = Vec::with_capacity(5 + avcc_payload.len());
    d.push(if is_idr { 0x17 } else { 0x27 });
    d.push(0x01); // AVCPacketType=1 NALU
    d.extend_from_slice(&[0x00, 0x00, 0x00]); // CompositionTime=0 (bf=0)
    d.extend_from_slice(avcc_payload);
    Ok(d)
}

pub fn flv_audio_tag_first_byte(cfg: &AdtsConfig) -> u8 {
    // SoundFormat=10 AAC, SoundRate=3 (44 kHz; ignorado para AAC),
    // SoundSize=1 (16 bit), SoundType mono/stereo.
    0xA0u8 | (3u8 << 2) | (1u8 << 1) | cfg.sound_type_bit()
}

pub fn build_aac_sequence_header_tag(cfg: &AdtsConfig) -> Vec<u8> {
    let asc = cfg.audio_specific_config();
    vec![flv_audio_tag_first_byte(cfg), 0x00, asc[0], asc[1]]
}

pub fn build_aac_raw_tag(cfg: &AdtsConfig, payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() + 2 > FLV_MAX_TAG_DATA {
        return Err(format!(
            "FLV: tag de audio demasiado grande ({} bytes)",
            payload.len() + 2
        ));
    }
    let mut d = Vec::with_capacity(2 + payload.len());
    d.push(flv_audio_tag_first_byte(cfg));
    d.push(0x01); // AACPacketType=1 raw AAC
    d.extend_from_slice(payload);
    Ok(d)
}

pub struct FlvMuxer<S: FlvTagSink> {
    sink: S,
    sps: Sps,
    pps: Pps,
    fps: u32,
    audio: Option<AdtsReader<Box<dyn AudioSource>>>,
    audio_config: Option<AdtsConfig>,
    pending_audio: Option<AdtsFrame>,
    next_audio_frame_idx: u64,
    /// Opt-in `--loop-audio` (solo muxer rust). Al llegar al EOF ADTS se hace
    /// seek al inicio del mismo archivo, se valida la ASC y se continúa con
    /// `next_audio_frame_idx` global. Granularidad típica 44.1 kHz:
    /// 431 tramas * 1024 / 44100 ≈ 10.0078 s de audio por cada 10 s de vídeo.
    loop_audio: bool,
    audio_rewinds: u64,
    video_frames_written: u64,
    last_timestamp_ms: Option<u64>,
}

impl<S: FlvTagSink> FlvMuxer<S> {
    pub fn with_sink(
        sink: S,
        sps: Sps,
        pps: Pps,
        sps_nal: Vec<u8>,
        pps_nal: Vec<u8>,
        fps: u32,
        audio_reader: Option<Box<dyn AudioSource>>,
    ) -> Result<Self> {
        Self::with_sink_loop_audio(
            sink, sps, pps, sps_nal, pps_nal, fps, audio_reader, false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_sink_loop_audio(
        mut sink: S,
        sps: Sps,
        pps: Pps,
        sps_nal: Vec<u8>,
        pps_nal: Vec<u8>,
        fps: u32,
        audio_reader: Option<Box<dyn AudioSource>>,
        loop_audio: bool,
    ) -> Result<Self> {
        if fps == 0 {
            return Err("FLV: fps=0 no válido".into());
        }
        let avcc = build_avc_decoder_configuration_record(&sps_nal, &pps_nal, &sps)?;
        let has_audio = audio_reader.is_some();
        sink.begin(has_audio, true)?;
        let mut muxer = FlvMuxer {
            sink,
            sps,
            pps,
            fps,
            audio: audio_reader.map(|r| AdtsReader::new(r)),
            audio_config: None,
            pending_audio: None,
            next_audio_frame_idx: 0,
            loop_audio,
            audio_rewinds: 0,
            video_frames_written: 0,
            last_timestamp_ms: None,
        };
        let vseq = build_avc_sequence_header_tag(&avcc);
        muxer.write_tag_checked(FLV_TAG_VIDEO, 0, &vseq)?;
        if has_audio {
            let first = {
                let reader = muxer.audio.as_mut().ok_or("FLV: audio ausente")?;
                reader.next_frame()?
            };
            let frame = first.ok_or("FLV: archivo ADTS vacío")?;
            let cfg = frame.config;
            let aseq = build_aac_sequence_header_tag(&cfg);
            muxer.audio_config = Some(cfg);
            muxer.pending_audio = Some(frame);
            muxer.write_tag_checked(FLV_TAG_AUDIO, 0, &aseq)?;
        }
        Ok(muxer)
    }

    pub fn bytes_written(&self) -> u64 {
        self.sink.bytes_written()
    }

    pub fn video_frames_written(&self) -> u64 {
        self.video_frames_written
    }

    pub fn audio_rewinds(&self) -> u64 {
        self.audio_rewinds
    }

    pub fn control_stats(&self) -> (u64, u64, u64) {
        self.sink.control_stats()
    }

    pub fn into_sink(self) -> S {
        self.sink
    }

    fn write_tag_checked(&mut self, tag_type: u8, timestamp_ms: u64, data: &[u8]) -> Result<()> {
        if let Some(last) = self.last_timestamp_ms {
            if timestamp_ms < last {
                return Err(format!(
                    "FLV: timestamp no monótono: {timestamp_ms} < {last}"
                ));
            }
        }
        self.sink.write_tag(tag_type, timestamp_ms, data)?;
        self.last_timestamp_ms = Some(timestamp_ms);
        Ok(())
    }

    /// Lee la siguiente trama ADTS; con `loop_audio` activo, al EOF rebobina
    /// el mismo flujo al inicio y valida que la ASC siga siendo la inicial.
    fn next_audio_frame(&mut self) -> Result<Option<AdtsFrame>> {
        let expected_cfg = self.audio_config;
        let loop_audio = self.loop_audio;
        let reader = match self.audio.as_mut() {
            Some(r) => r,
            None => return Ok(None),
        };
        if let Some(frame) = reader.next_frame()? {
            return Ok(Some(frame));
        }
        if !loop_audio {
            return Ok(None);
        }
        let expected = expected_cfg.ok_or("FLV: configuración de audio ausente al rebobinar")?;
        reader.rewind()?;
        let frame = reader
            .next_frame()?
            .ok_or("FLV: archivo ADTS vacío al rebobinar")?;
        let expected_asc = expected.audio_specific_config();
        let got_asc = frame.config.audio_specific_config();
        if got_asc != expected_asc {
            return Err(format!(
                "ADTS: AudioSpecificConfig cambió al rebobinar: {:02x?} != {:02x?}",
                got_asc, expected_asc
            ));
        }
        self.audio_rewinds += 1;
        Ok(Some(frame))
    }

    fn flush_audio_before(&mut self, limit_ms: u64) -> Result<()> {
        while let Some(frame) = self.pending_audio.take() {
            let cfg = self.audio_config.ok_or("FLV: configuración de audio ausente")?;
            let dts = audio_dts_ms(self.next_audio_frame_idx, cfg.sample_rate)?;
            if dts >= limit_ms {
                self.pending_audio = Some(frame);
                break;
            }
            let data = build_aac_raw_tag(&cfg, &frame.payload)?;
            self.write_tag_checked(FLV_TAG_AUDIO, dts, &data)?;
            self.next_audio_frame_idx += 1;
            let next = self.next_audio_frame()?;
            self.pending_audio = next;
        }
        Ok(())
    }

    /// Escribe un chunk Annex B como tags de vídeo FLV, intercalando audio por
    /// DTS. `first_frame_idx` es el índice global del primer frame del chunk.
    pub fn write_video_chunk(
        &mut self,
        annex_b: &[u8],
        first_frame_idx: u64,
        expected_frames: usize,
    ) -> Result<()> {
        let aus = annex_b_to_avcc_access_units(annex_b, &self.sps, &self.pps)?;
        if aus.len() != expected_frames {
            return Err(format!(
                "FLV: chunk contiene {} access units != {} esperados",
                aus.len(),
                expected_frames
            ));
        }
        for (i, au) in aus.iter().enumerate() {
            let frame_idx = first_frame_idx
                .checked_add(i as u64)
                .ok_or("FLV: frame_idx desborda")?;
            let dts = video_dts_ms(frame_idx, self.fps)?;
            self.flush_audio_before(dts)?;
            let data = build_avc_nalu_tag(au.is_idr, &au.data)?;
            self.write_tag_checked(FLV_TAG_VIDEO, dts, &data)?;
            self.video_frames_written += 1;
        }
        self.sink.flush()
    }

    pub fn finish(&mut self, total_video_duration_ms: u64) -> Result<()> {
        self.flush_audio_before(total_video_duration_ms)?;
        self.sink.close()
    }
}

impl<W: Write> FlvMuxer<FlvWriter<W>> {
    pub fn new(
        out: W,
        sps: Sps,
        pps: Pps,
        sps_nal: Vec<u8>,
        pps_nal: Vec<u8>,
        fps: u32,
        audio_reader: Option<Box<dyn AudioSource>>,
    ) -> Result<Self> {
        Self::with_sink(
            FlvWriter::new(out),
            sps,
            pps,
            sps_nal,
            pps_nal,
            fps,
            audio_reader,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_loop_audio(
        out: W,
        sps: Sps,
        pps: Pps,
        sps_nal: Vec<u8>,
        pps_nal: Vec<u8>,
        fps: u32,
        audio_reader: Option<Box<dyn AudioSource>>,
        loop_audio: bool,
    ) -> Result<Self> {
        Self::with_sink_loop_audio(
            FlvWriter::new(out),
            sps,
            pps,
            sps_nal,
            pps_nal,
            fps,
            audio_reader,
            loop_audio,
        )
    }

    pub fn into_writer(self) -> W {
        self.into_sink().into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitstream::bit::BitWriter;
    use crate::bitstream::ebsp::rbsp_to_ebsp;
    use std::io::Cursor;

    fn make_sps_nal(profile: u8, level: u8, w_mbs: u32, h_mbs: u32, poc_type: u32) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_bits(profile as u32, 8);
        w.write_bits(0, 8);
        w.write_bits(level as u32, 8);
        w.write_ue(0);
        if profile == 100 {
            w.write_ue(1);
            w.write_ue(0);
            w.write_ue(0);
            w.write_bit(0);
            w.write_bit(0);
        }
        w.write_ue(4);
        w.write_ue(poc_type);
        if poc_type == 0 {
            w.write_ue(2);
        }
        w.write_ue(1);
        w.write_bit(0);
        w.write_ue(w_mbs - 1);
        w.write_ue(h_mbs - 1);
        w.write_bit(1);
        w.write_bit(1);
        w.write_bit(0);
        w.write_bit(0);
        w.write_bit(1);
        let mut nal = vec![0x67u8];
        nal.extend(w.into_bytes());
        nal
    }

    fn make_pps_nal(init_qp: i32) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_ue(0);
        w.write_ue(0);
        w.write_bit(1);
        w.write_bit(0);
        w.write_ue(0);
        w.write_ue(0);
        w.write_ue(0);
        w.write_bit(0);
        w.write_bits(0, 2);
        w.write_se(init_qp);
        w.write_se(0);
        w.write_se(0);
        w.write_bit(1);
        w.write_bit(0);
        w.write_bit(0);
        w.write_bit(1);
        let mut nal = vec![0x68u8];
        nal.extend(w.into_bytes());
        nal
    }

    fn make_slice_nal(
        is_idr: bool,
        first_mb: u32,
        frame_num: u32,
        idr_pic_id: u32,
        poc_lsb: u32,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_ue(first_mb);
        w.write_ue(if is_idr { 2 } else { 0 });
        w.write_ue(0);
        w.write_bits(frame_num, 8);
        if is_idr {
            w.write_ue(idr_pic_id);
        }
        w.write_bits(poc_lsb, 6);
        if is_idr {
            w.write_bit(0);
            w.write_bit(0);
        } else {
            w.write_bit(0);
            w.write_bit(0);
            w.write_bit(0);
            w.write_ue(0);
        }
        w.write_se(0);
        w.write_ue(0);
        w.write_se(0);
        w.write_se(0);
        w.write_cabac_alignment();
        w.append_bytes(payload).unwrap();
        let rbsp = w.into_bytes();
        let mut nal = vec![if is_idr { 0x65u8 } else { 0x41u8 }];
        nal.extend(rbsp_to_ebsp(&rbsp).unwrap());
        nal
    }

    fn make_adts_frame(
        profile: u8,
        sf_index: u8,
        ch_cfg: u8,
        protection_absent: bool,
        payload: &[u8],
    ) -> Vec<u8> {
        let header_len = if protection_absent { 7 } else { 9 };
        let frame_len = header_len + payload.len();
        let mut h = vec![0u8; header_len];
        h[0] = 0xFF;
        h[1] = 0xF0 | if protection_absent { 1 } else { 0 };
        h[2] = ((profile & 0x03) << 6)
            | ((sf_index & 0x0F) << 2)
            | ((ch_cfg >> 2) & 0x01);
        h[3] = ((ch_cfg & 0x03) << 6) | (((frame_len >> 11) & 0x03) as u8);
        h[4] = ((frame_len >> 3) & 0xFF) as u8;
        h[5] = (((frame_len & 0x07) << 5) as u8) | 0x1F;
        h[6] = (0x3F << 2) as u8;
        h.extend_from_slice(payload);
        h
    }

    struct ParsedTag {
        tag_type: u8,
        timestamp: u32,
        data: Vec<u8>,
    }

    fn parse_flv(bytes: &[u8]) -> (u8, Vec<ParsedTag>) {
        assert!(bytes.len() >= 13);
        assert_eq!(&bytes[0..3], b"FLV");
        assert_eq!(bytes[3], 1);
        let flags = bytes[4];
        assert_eq!(
            u32::from_be_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]),
            9
        );
        assert_eq!(&bytes[9..13], &[0, 0, 0, 0]);
        let mut pos = 13usize;
        let mut tags = Vec::new();
        while pos < bytes.len() {
            assert!(pos + 11 <= bytes.len());
            let tag_type = bytes[pos];
            let size = ((bytes[pos + 1] as usize) << 16)
                | ((bytes[pos + 2] as usize) << 8)
                | bytes[pos + 3] as usize;
            let ts_lower = ((bytes[pos + 4] as u32) << 16)
                | ((bytes[pos + 5] as u32) << 8)
                | bytes[pos + 6] as u32;
            let ts_ext = bytes[pos + 7] as u32;
            let ts = ts_lower | (ts_ext << 24);
            assert_eq!(&bytes[pos + 8..pos + 11], &[0, 0, 0]);
            let data_start = pos + 11;
            let data_end = data_start + size;
            assert!(data_end + 4 <= bytes.len());
            let data = bytes[data_start..data_end].to_vec();
            let prev = u32::from_be_bytes([
                bytes[data_end],
                bytes[data_end + 1],
                bytes[data_end + 2],
                bytes[data_end + 3],
            ]);
            assert_eq!(prev as usize, 11 + size);
            tags.push(ParsedTag { tag_type, timestamp: ts, data });
            pos = data_end + 4;
        }
        assert_eq!(pos, bytes.len());
        (flags, tags)
    }

    #[test]
    fn flv_header_extended_timestamp_and_previous_tag_size() {
        let mut w = FlvWriter::new(Vec::new());
        w.write_header(true, true).unwrap();
        w.write_tag(FLV_TAG_VIDEO, 0x0100_0005, &[0xAA, 0xBB]).unwrap();
        w.write_tag(FLV_TAG_AUDIO, 0x0000_0017, &[0xAF, 0x01, 0x42]).unwrap();
        let bytes = w.into_inner();
        let (flags, tags) = parse_flv(&bytes);
        assert_eq!(flags, 0x05);
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].tag_type, FLV_TAG_VIDEO);
        assert_eq!(tags[0].timestamp, 0x0100_0005);
        assert_eq!(tags[0].data, vec![0xAA, 0xBB]);
        // Verifica bytes concretos: lower 24 BE + ExtendedTimestamp.
        assert_eq!(&bytes[13..17], &[9, 0, 0, 2]);
        assert_eq!(&bytes[17..21], &[0x00, 0x00, 0x05, 0x01]);
        assert_eq!(&bytes[21..24], &[0, 0, 0]);
        assert_eq!(&bytes[24..26], &[0xAA, 0xBB]);
        assert_eq!(&bytes[26..30], &[0, 0, 0, 13]);
        assert_eq!(tags[1].timestamp, 23);
        assert_eq!(&bytes[30..34], &[8, 0, 0, 3]);
        assert_eq!(&bytes[34..38], &[0x00, 0x00, 0x17, 0x00]);
        assert_eq!(&bytes[38..41], &[0, 0, 0]);
        assert_eq!(&bytes[41..44], &[0xAF, 0x01, 0x42]);
        assert_eq!(&bytes[44..48], &[0, 0, 0, 14]);

        let mut w2 = FlvWriter::new(Vec::new());
        w2.write_header(false, true).unwrap();
        let bytes2 = w2.into_inner();
        assert_eq!(bytes2[4], 0x01);
        let mut w3 = FlvWriter::new(Vec::new());
        w3.write_header(true, false).unwrap();
        assert_eq!(w3.into_inner()[4], 0x04);
    }

    #[test]
    fn flv_timestamp_wrap_policy_32bit() {
        assert_eq!(flv_timestamp_u32(0x00FF_FFFF), 0x00FF_FFFF);
        assert_eq!(flv_timestamp_u32(0x0100_0000), 0x0100_0000);
        assert_eq!(flv_timestamp_u32(0xFFFF_FFFF), 0xFFFF_FFFF);
        assert_eq!(flv_timestamp_u32(0x1_0000_0000), 0);
        assert_eq!(flv_timestamp_u32(0x1_0000_0005), 5);

        let mut w = FlvWriter::new(Vec::new());
        w.write_header(false, true).unwrap();
        w.write_tag(FLV_TAG_VIDEO, 0x1_0000_0005, &[0x17]).unwrap();
        let bytes = w.into_inner();
        assert_eq!(&bytes[17..21], &[0x00, 0x00, 0x05, 0x00]);
    }

    #[test]
    fn dts_accumulators_are_exact_integer_and_monotonic() {
        assert_eq!(audio_dts_ms(0, 44100).unwrap(), 0);
        assert_eq!(audio_dts_ms(1, 44100).unwrap(), 23);
        assert_eq!(audio_dts_ms(100, 44100).unwrap(), 2321);
        assert_eq!(audio_dts_ms(44100, 44100).unwrap(), 1_024_000);
        assert_eq!(audio_dts_ms(48000, 48000).unwrap(), 1_024_000);
        assert_eq!(audio_dts_ms(1_000_000, 44100).unwrap(), 23_219_954);
        assert!(audio_dts_ms(1_000_000, 44100).unwrap() > (1u64 << 24));
        let mut last = 0u64;
        for idx in 0..5000u64 {
            let d = audio_dts_ms(idx, 44100).unwrap();
            if idx > 0 {
                assert!(d > last);
            } else {
                assert_eq!(d, 0);
            }
            last = d;
        }

        assert_eq!(video_dts_ms(0, 24).unwrap(), 0);
        assert_eq!(video_dts_ms(1, 24).unwrap(), 41);
        assert_eq!(video_dts_ms(2, 24).unwrap(), 83);
        assert_eq!(video_dts_ms(24, 24).unwrap(), 1000);
        assert_eq!(video_dts_ms(2880, 24).unwrap(), 120_000);
        let mut lastv = 0u64;
        for idx in 0..10000u64 {
            let d = video_dts_ms(idx, 24).unwrap();
            assert!(d >= lastv);
            lastv = d;
        }
        assert!(video_dts_ms(0, 0).is_err());
        assert!(audio_dts_ms(0, 0).is_err());
    }

    #[test]
    fn avcc_decoder_configuration_record_high_and_baseline() {
        let sps_nal = make_sps_nal(100, 31, 80, 45, 0);
        let pps_nal = make_pps_nal(0);
        let sps = Sps::parse_nal(&sps_nal).unwrap();
        let avcc = build_avc_decoder_configuration_record(&sps_nal, &pps_nal, &sps).unwrap();
        assert_eq!(avcc[0], 1);
        assert_eq!(avcc[1], 100);
        assert_eq!(avcc[2], 0);
        assert_eq!(avcc[3], 31);
        assert_eq!(avcc[4], 0xFF);
        assert_eq!(avcc[5], 0xE1);
        let sps_len = u16::from_be_bytes([avcc[6], avcc[7]]) as usize;
        assert_eq!(sps_len, sps_nal.len());
        assert_eq!(&avcc[8..8 + sps_len], &sps_nal[..]);
        let mut off = 8 + sps_len;
        assert_eq!(avcc[off], 1);
        off += 1;
        let pps_len = u16::from_be_bytes([avcc[off], avcc[off + 1]]) as usize;
        off += 2;
        assert_eq!(pps_len, pps_nal.len());
        assert_eq!(&avcc[off..off + pps_len], &pps_nal[..]);
        off += pps_len;
        assert_eq!(&avcc[off..], &[0xFD, 0xF8, 0xF8, 0x00]);
        assert_eq!(off + 4, avcc.len());

        let sps_b_nal = make_sps_nal(66, 31, 80, 45, 0);
        let sps_b = Sps::parse_nal(&sps_b_nal).unwrap();
        let avcc_b = build_avc_decoder_configuration_record(&sps_b_nal, &pps_nal, &sps_b).unwrap();
        assert_eq!(avcc_b.len(), 11 + sps_b_nal.len() + pps_nal.len());
        assert_eq!(&avcc_b[avcc_b.len() - pps_nal.len()..], &pps_nal[..]);
    }

    #[test]
    fn annex_b_to_avcc_groups_slices_and_strips_headers_and_aud() {
        let sps_nal = make_sps_nal(100, 31, 80, 45, 0);
        let pps_nal = make_pps_nal(0);
        let sps = Sps::parse_nal(&sps_nal).unwrap();
        let pps = Pps::parse_nal(&pps_nal, &sps).unwrap();
        let idr1 = make_slice_nal(true, 0, 0, 0, 0, &[0xAA, 0xBB]);
        let idr2 = make_slice_nal(true, 640, 0, 0, 0, &[0xCC, 0xDD]);
        let p1 = make_slice_nal(false, 0, 1, 0, 1, &[0xEE, 0xFF]);
        let aud = vec![0x09u8, 0xF0];
        let mut annex = Vec::new();
        for nal in [&sps_nal, &pps_nal, &aud, &idr1, &idr2, &aud, &p1] {
            annex.extend_from_slice(&[0, 0, 0, 1]);
            annex.extend_from_slice(nal);
        }
        let aus = annex_b_to_avcc_access_units(&annex, &sps, &pps).unwrap();
        assert_eq!(aus.len(), 2);
        assert!(aus[0].is_idr);
        assert!(!aus[1].is_idr);
        let mut exp0 = Vec::new();
        for nal in [&idr1, &idr2] {
            exp0.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            exp0.extend_from_slice(nal);
        }
        assert_eq!(aus[0].data, exp0);
        let mut exp1 = Vec::new();
        exp1.extend_from_slice(&(p1.len() as u32).to_be_bytes());
        exp1.extend_from_slice(&p1);
        assert_eq!(aus[1].data, exp1);
        // No deben quedar NALs SPS/PPS/AUD en el payload AVCC.
        for au in &aus {
            let mut pos = 0usize;
            while pos < au.data.len() {
                let len = u32::from_be_bytes([
                    au.data[pos],
                    au.data[pos + 1],
                    au.data[pos + 2],
                    au.data[pos + 3],
                ]) as usize;
                pos += 4;
                let t = au.data[pos] & 0x1f;
                assert!(t != 7 && t != 8 && t != 9, "NAL {t} no debe estar en AVCC");
                pos += len;
            }
            assert_eq!(pos, au.data.len());
        }
    }

    #[test]
    fn annex_b_to_avcc_rejects_incompatible_sps_and_pps() {
        let sps_nal = make_sps_nal(100, 31, 80, 45, 0);
        let pps_nal = make_pps_nal(0);
        let sps = Sps::parse_nal(&sps_nal).unwrap();
        let pps = Pps::parse_nal(&pps_nal, &sps).unwrap();
        let idr = make_slice_nal(true, 0, 0, 0, 0, &[0xAA]);

        let bad_sps_nal = make_sps_nal(100, 40, 80, 45, 0);
        let mut annex = Vec::new();
        for nal in [&bad_sps_nal, &pps_nal, &idr] {
            annex.extend_from_slice(&[0, 0, 0, 1]);
            annex.extend_from_slice(nal);
        }
        let err = annex_b_to_avcc_access_units(&annex, &sps, &pps).unwrap_err();
        assert!(err.contains("SPS"), "{err}");

        let bad_pps_nal = make_pps_nal(-2);
        let mut annex2 = Vec::new();
        for nal in [&sps_nal, &bad_pps_nal, &idr] {
            annex2.extend_from_slice(&[0, 0, 0, 1]);
            annex2.extend_from_slice(nal);
        }
        let err2 = annex_b_to_avcc_access_units(&annex2, &sps, &pps).unwrap_err();
        assert!(err2.contains("PPS"), "{err2}");
    }

    #[test]
    fn adts_header_asc_and_reader() {
        let f1 = make_adts_frame(1, 4, 2, true, &[1, 2, 3]);
        let f2 = make_adts_frame(1, 4, 2, true, &[4, 5]);
        let mut stream = Vec::new();
        stream.extend_from_slice(&f1);
        stream.extend_from_slice(&f2);
        let mut r = AdtsReader::new(Cursor::new(stream));
        let a = r.next_frame().unwrap().unwrap();
        assert_eq!(a.config.object_type, 2);
        assert_eq!(a.config.sampling_frequency_index, 4);
        assert_eq!(a.config.sample_rate, 44100);
        assert_eq!(a.config.channel_configuration, 2);
        assert_eq!(a.config.channels, 2);
        assert_eq!(a.config.audio_specific_config(), [0x12, 0x10]);
        assert_eq!(a.payload, vec![1, 2, 3]);
        let b = r.next_frame().unwrap().unwrap();
        assert_eq!(b.payload, vec![4, 5]);
        assert!(r.next_frame().unwrap().is_none());
        assert_eq!(r.frames_read(), 2);
        assert_eq!(flv_audio_tag_first_byte(&a.config), 0xAF);

        let mono = AdtsConfig {
            object_type: 2,
            sampling_frequency_index: 4,
            sample_rate: 44100,
            channel_configuration: 1,
            channels: 1,
        };
        assert_eq!(mono.audio_specific_config(), [0x12, 0x08]);
        assert_eq!(flv_audio_tag_first_byte(&mono), 0xAE);
        let asc48 = AdtsConfig {
            object_type: 2,
            sampling_frequency_index: 3,
            sample_rate: 48000,
            channel_configuration: 2,
            channels: 2,
        };
        assert_eq!(asc48.audio_specific_config(), [0x11, 0x90]);

        // ADTS con CRC (protection_absent=0): header de 9 bytes.
        let with_crc = make_adts_frame(1, 4, 2, false, &[9, 8, 7]);
        let h = parse_adts_header(&with_crc[..7]).unwrap();
        assert_eq!(h.header_len, 9);
        assert!(!h.protection_absent);
        let mut rc = AdtsReader::new(Cursor::new(with_crc));
        let fr = rc.next_frame().unwrap().unwrap();
        assert_eq!(fr.payload, vec![9, 8, 7]);

        // Cambio de configuración entre frames debe fallar.
        let mut bad = make_adts_frame(1, 4, 2, true, &[1]);
        bad.extend_from_slice(&make_adts_frame(1, 4, 1, true, &[2]));
        let mut rb = AdtsReader::new(Cursor::new(bad));
        assert!(rb.next_frame().unwrap().is_some());
        let err = rb.next_frame().unwrap_err();
        assert!(err.contains("configuración"), "{err}");
    }

    #[test]
    fn flv_muxer_interleaves_monotonic_dts_starting_at_zero() {
        let sps_nal = make_sps_nal(100, 31, 80, 45, 0);
        let pps_nal = make_pps_nal(0);
        let sps = Sps::parse_nal(&sps_nal).unwrap();
        let pps = Pps::parse_nal(&pps_nal, &sps).unwrap();
        let idr = make_slice_nal(true, 0, 0, 0, 0, &[0xAA, 0xBB]);
        let p1 = make_slice_nal(false, 0, 1, 0, 1, &[0xCC, 0xDD]);
        let mut annex = Vec::new();
        for nal in [&sps_nal, &pps_nal, &idr, &p1] {
            annex.extend_from_slice(&[0, 0, 0, 1]);
            annex.extend_from_slice(nal);
        }
        let mut audio_bytes = Vec::new();
        for i in 0..6u8 {
            audio_bytes.extend_from_slice(&make_adts_frame(1, 4, 2, true, &[0x10 + i, 0x20 + i]));
        }
        let mut mux = FlvMuxer::new(
            Cursor::new(Vec::new()),
            sps,
            pps,
            sps_nal,
            pps_nal,
            24,
            Some(Box::new(Cursor::new(audio_bytes))),
        )
        .unwrap();
        mux.write_video_chunk(&annex, 0, 2).unwrap();
        let duration = video_dts_ms(2, 24).unwrap();
        mux.finish(duration).unwrap();
        let frames_written = mux.video_frames_written();
        let bytes = mux.into_writer().into_inner();
        let (flags, tags) = parse_flv(&bytes);
        assert_eq!(flags, 0x05);

        let mut timestamps = Vec::new();
        let mut video_nals = Vec::new();
        let mut audio_raw = Vec::new();
        let mut saw_vseq = 0usize;
        let mut saw_aseq = 0usize;
        for t in &tags {
            timestamps.push(t.timestamp);
            if t.tag_type == FLV_TAG_VIDEO {
                if t.data[1] == 0 {
                    saw_vseq += 1;
                    assert_eq!(t.timestamp, 0);
                    assert_eq!(t.data[0], 0x17);
                } else {
                    assert_eq!(t.data[1], 1);
                    assert_eq!(&t.data[2..5], &[0, 0, 0]);
                    video_nals.push((t.timestamp, t.data[0], t.data[5..].to_vec()));
                }
            } else if t.tag_type == FLV_TAG_AUDIO {
                if t.data[1] == 0 {
                    saw_aseq += 1;
                    assert_eq!(t.timestamp, 0);
                    assert_eq!(t.data[0], 0xAF);
                    assert_eq!(&t.data[2..], &[0x12, 0x10]);
                } else {
                    assert_eq!(t.data[1], 1);
                    assert_eq!(t.data[0], 0xAF);
                    audio_raw.push((t.timestamp, t.data[2..].to_vec()));
                }
            }
        }
        assert_eq!(saw_vseq, 1);
        assert_eq!(saw_aseq, 1);
        assert_eq!(video_nals.len(), 2);
        assert_eq!(video_nals[0].0, 0);
        assert_eq!(video_nals[0].1, 0x17);
        assert_eq!(video_nals[1].0, 41);
        assert_eq!(video_nals[1].1, 0x27);
        assert_eq!(audio_raw.len(), 4);
        assert_eq!(
            audio_raw.iter().map(|x| x.0).collect::<Vec<_>>(),
            vec![0, 23, 46, 69]
        );
        for (i, (ts, payload)) in audio_raw.iter().enumerate() {
            assert_eq!(*ts as u64, audio_dts_ms(i as u64, 44100).unwrap());
            assert_eq!(payload[0], 0x10 + i as u8);
        }
        assert!(timestamps.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(timestamps[0], 0);
        assert_eq!(frames_written, 2);
    }

    #[test]
    fn flv_muxer_video_only_and_rejects_bad_sps_in_chunk() {
        let sps_nal = make_sps_nal(100, 31, 80, 45, 0);
        let pps_nal = make_pps_nal(0);
        let sps = Sps::parse_nal(&sps_nal).unwrap();
        let pps = Pps::parse_nal(&pps_nal, &sps).unwrap();
        let idr = make_slice_nal(true, 0, 0, 0, 0, &[0xAA]);
        let mut annex = Vec::new();
        for nal in [&sps_nal, &pps_nal, &idr] {
            annex.extend_from_slice(&[0, 0, 0, 1]);
            annex.extend_from_slice(nal);
        }
        let mut mux = FlvMuxer::new(
            Cursor::new(Vec::new()),
            sps.clone(),
            pps.clone(),
            sps_nal.clone(),
            pps_nal.clone(),
            24,
            None,
        )
        .unwrap();
        mux.write_video_chunk(&annex, 0, 1).unwrap();
        mux.finish(video_dts_ms(1, 24).unwrap()).unwrap();
        let bytes = mux.into_writer().into_inner();
        let (flags, tags) = parse_flv(&bytes);
        assert_eq!(flags, 0x01);
        assert!(tags.iter().all(|t| t.tag_type != FLV_TAG_AUDIO));
        assert_eq!(
            tags.iter()
                .filter(|t| t.tag_type == FLV_TAG_VIDEO && t.data[1] == 1)
                .count(),
            1
        );

        let bad_sps_nal = make_sps_nal(100, 40, 80, 45, 0);
        let mut bad_annex = Vec::new();
        for nal in [&bad_sps_nal, &pps_nal, &idr] {
            bad_annex.extend_from_slice(&[0, 0, 0, 1]);
            bad_annex.extend_from_slice(nal);
        }
        let mut mux2 = FlvMuxer::new(
            Cursor::new(Vec::new()),
            sps,
            pps,
            sps_nal,
            pps_nal,
            24,
            None,
        )
        .unwrap();
        let err = mux2.write_video_chunk(&bad_annex, 0, 1).unwrap_err();
        assert!(err.contains("SPS"), "{err}");
    }

    fn make_annex_video(sps_nal: &[u8], pps_nal: &[u8], frames: usize) -> Vec<u8> {
        let mut annex = Vec::new();
        for nal in [sps_nal, pps_nal] {
            annex.extend_from_slice(&[0, 0, 0, 1]);
            annex.extend_from_slice(nal);
        }
        for i in 0..frames {
            let nal = if i == 0 {
                make_slice_nal(true, 0, 0, 0, 0, &[0xAA])
            } else {
                make_slice_nal(false, 0, i as u32, 0, i as u32, &[0xBB])
            };
            annex.extend_from_slice(&[0, 0, 0, 1]);
            annex.extend_from_slice(&nal);
        }
        annex
    }

    fn audio_tag_summary(tags: &[ParsedTag]) -> (usize, Vec<(u32, Vec<u8>)>) {
        let mut seq_headers = 0usize;
        let mut raw = Vec::new();
        for t in tags {
            if t.tag_type != FLV_TAG_AUDIO {
                continue;
            }
            if t.data[1] == 0 {
                seq_headers += 1;
            } else {
                assert_eq!(t.data[1], 1);
                raw.push((t.timestamp, t.data[2..].to_vec()));
            }
        }
        (seq_headers, raw)
    }

    #[test]
    fn flv_muxer_loop_audio_multiple_rewinds_single_seq_header_strict_dts() {
        let sps_nal = make_sps_nal(100, 31, 80, 45, 0);
        let pps_nal = make_pps_nal(0);
        let sps = Sps::parse_nal(&sps_nal).unwrap();
        let pps = Pps::parse_nal(&pps_nal, &sps).unwrap();
        let annex = make_annex_video(&sps_nal, &pps_nal, 10);
        let mut audio_bytes = Vec::new();
        for b in [0x31u8, 0x32, 0x33] {
            audio_bytes.extend_from_slice(&make_adts_frame(1, 4, 2, true, &[b, b]));
        }
        let mut mux = FlvMuxer::new_loop_audio(
            Cursor::new(Vec::new()),
            sps,
            pps,
            sps_nal,
            pps_nal,
            24,
            Some(Box::new(Cursor::new(audio_bytes))),
            true,
        )
        .unwrap();
        mux.write_video_chunk(&annex, 0, 10).unwrap();
        let duration = video_dts_ms(10, 24).unwrap();
        mux.finish(duration).unwrap();
        assert!(mux.audio_rewinds() >= 2, "debe haber varios EOF/rebobinados");
        let bytes = mux.into_writer().into_inner();
        let (flags, tags) = parse_flv(&bytes);
        assert_eq!(flags, 0x05);
        let (seq_headers, raw) = audio_tag_summary(&tags);
        assert_eq!(seq_headers, 1, "un único AACSequenceHeader (AACPacketType=0)");
        assert_eq!(raw.len(), 18, "431 tramas/10s: aquí 3 tramas repetidas hasta <416ms");
        let mut last_ts = None;
        for (i, (ts, payload)) in raw.iter().enumerate() {
            let expected_ts = audio_dts_ms(i as u64, 44100).unwrap() as u32;
            assert_eq!(*ts, expected_ts, "DTS global monótono en trama {i}");
            if let Some(prev) = last_ts {
                assert!(*ts > prev, "DTS de audio estrictamente creciente en trama {i}");
            }
            last_ts = Some(*ts);
            let expected_b = [0x31u8, 0x32, 0x33][i % 3];
            assert_eq!(payload, &[expected_b, expected_b], "payload continúa entre loops");
        }
        // El límite de no emitir audio con DTS inicial >= duración se conserva.
        let next_dts = audio_dts_ms(raw.len() as u64, 44100).unwrap();
        assert!(next_dts >= duration as u64);
    }

    struct SwitchAfterSeek {
        first: Vec<u8>,
        second: Vec<u8>,
        pos: usize,
        use_second: bool,
    }

    impl Read for SwitchAfterSeek {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let data = if self.use_second { &self.second } else { &self.first };
            if self.pos >= data.len() {
                return Ok(0);
            }
            let n = buf.len().min(data.len() - self.pos);
            buf[..n].copy_from_slice(&data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl Seek for SwitchAfterSeek {
        fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
            match from {
                SeekFrom::Start(0) => {
                    self.pos = 0;
                    self.use_second = true;
                    Ok(0)
                }
                SeekFrom::Start(n) => {
                    self.pos = n as usize;
                    Ok(n)
                }
                _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "seek no soportado")),
            }
        }
    }

    #[test]
    fn flv_muxer_loop_audio_rejects_asc_change_on_rewind() {
        let sps_nal = make_sps_nal(100, 31, 80, 45, 0);
        let pps_nal = make_pps_nal(0);
        let sps = Sps::parse_nal(&sps_nal).unwrap();
        let pps = Pps::parse_nal(&pps_nal, &sps).unwrap();
        let annex = make_annex_video(&sps_nal, &pps_nal, 10);
        let mut first = Vec::new();
        for b in [0x11u8, 0x12] {
            first.extend_from_slice(&make_adts_frame(1, 4, 2, true, &[b]));
        }
        let mut second = Vec::new();
        for b in [0x21u8, 0x22] {
            second.extend_from_slice(&make_adts_frame(1, 4, 1, true, &[b]));
        }
        let source = SwitchAfterSeek { first, second, pos: 0, use_second: false };
        let mut mux = FlvMuxer::new_loop_audio(
            Cursor::new(Vec::new()),
            sps,
            pps,
            sps_nal,
            pps_nal,
            24,
            Some(Box::new(source)),
            true,
        )
        .unwrap();
        let err = mux.write_video_chunk(&annex, 0, 10).unwrap_err();
        assert!(err.contains("AudioSpecificConfig"), "{err}");
        assert!(err.contains("rebobinar"), "{err}");
    }

    #[test]
    fn flv_muxer_without_loop_audio_stops_at_eof_unchanged() {
        let sps_nal = make_sps_nal(100, 31, 80, 45, 0);
        let pps_nal = make_pps_nal(0);
        let sps = Sps::parse_nal(&sps_nal).unwrap();
        let pps = Pps::parse_nal(&pps_nal, &sps).unwrap();
        let annex = make_annex_video(&sps_nal, &pps_nal, 10);
        let mut audio_bytes = Vec::new();
        for b in [0x41u8, 0x42] {
            audio_bytes.extend_from_slice(&make_adts_frame(1, 4, 2, true, &[b]));
        }
        let mut mux = FlvMuxer::new(
            Cursor::new(Vec::new()),
            sps,
            pps,
            sps_nal,
            pps_nal,
            24,
            Some(Box::new(Cursor::new(audio_bytes))),
        )
        .unwrap();
        mux.write_video_chunk(&annex, 0, 10).unwrap();
        let duration = video_dts_ms(10, 24).unwrap();
        mux.finish(duration).unwrap();
        assert_eq!(mux.audio_rewinds(), 0);
        let bytes = mux.into_writer().into_inner();
        let (_, tags) = parse_flv(&bytes);
        let (seq_headers, raw) = audio_tag_summary(&tags);
        assert_eq!(seq_headers, 1);
        assert_eq!(raw.len(), 2, "sin loop-audio no se repite el archivo");
        assert_eq!(raw[0].0, 0);
        assert_eq!(raw[1].0, 23);
    }
}
