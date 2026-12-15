//! Discord Gateway wire codecs: streaming `zstd-stream` / `zlib-stream` compression
//! and JSON / Erlang External Term Format (`etf`) payload codecs.
//!
//! `voxcord-net` maintains two **independent** streaming compression contexts per
//! Gateway session (upstream side and client side) so dropping, modifying, or
//! replacing events never desynchronizes either sliding compression window.

use std::io::Write;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use serde_json::{Map, Number, Value};
use thiserror::Error;

/// Discord `zlib-stream` per-message flush marker.
const ZLIB_SUFFIX: [u8; 4] = [0x00, 0x00, 0xff, 0xff];

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("zlib decompression error: {0}")]
    ZlibDecompress(String),
    #[error("zlib compression error: {0}")]
    ZlibCompress(String),
    #[error("zstd error: {0}")]
    Zstd(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("etf decode error: {0}")]
    EtfDecode(String),
    #[error("etf encode error: {0}")]
    EtfEncode(String),
}

/// Negotiated Gateway transport compression mode (`compress=...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayCompression {
    None,
    ZlibStream,
    ZstdStream,
}

/// Negotiated Gateway payload encoding (`encoding=...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayEncoding {
    Json,
    Etf,
}

impl GatewayCompression {
    pub fn from_query(query: Option<&str>) -> Self {
        let Some(q) = query else {
            return Self::None;
        };
        for pair in q.split('&') {
            if let Some(val) = pair.strip_prefix("compress=") {
                return match val {
                    "zstd-stream" => Self::ZstdStream,
                    "zlib-stream" => Self::ZlibStream,
                    _ => Self::None,
                };
            }
        }
        Self::None
    }
}

impl GatewayEncoding {
    pub fn from_query(query: Option<&str>) -> Self {
        let Some(q) = query else {
            return Self::Json;
        };
        for pair in q.split('&') {
            if let Some(val) = pair.strip_prefix("encoding=") {
                return match val {
                    "etf" => Self::Etf,
                    _ => Self::Json,
                };
            }
        }
        Self::Json
    }
}

/// Stateful per-direction streaming decompressor (`none`, `zlib-stream`, or `zstd-stream`).
pub enum StreamDecompressor {
    None,
    Zlib {
        inner: Decompress,
        pending: Vec<u8>,
    },
    Zstd {
        decoder: zstd::stream::raw::Decoder<'static>,
    },
}

impl StreamDecompressor {
    pub fn new(mode: GatewayCompression) -> Result<Self, CodecError> {
        match mode {
            GatewayCompression::None => Ok(Self::None),
            GatewayCompression::ZlibStream => Ok(Self::Zlib {
                inner: Decompress::new(true),
                pending: Vec::new(),
            }),
            GatewayCompression::ZstdStream => Ok(Self::Zstd {
                decoder: zstd::stream::raw::Decoder::new()?,
            }),
        }
    }

    /// Feeds one WebSocket frame payload. Returns `Ok(Some(bytes))` once a complete
    /// Gateway payload has been assembled and decompressed.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<Option<Vec<u8>>, CodecError> {
        match self {
            Self::None => Ok(Some(chunk.to_vec())),
            Self::Zlib { inner, pending } => {
                pending.extend_from_slice(chunk);
                if pending.len() < 4 || !pending.ends_with(&ZLIB_SUFFIX) {
                    return Ok(None);
                }
                let input = std::mem::take(pending);
                let mut out = Vec::with_capacity(input.len() * 4);
                let mut consumed = 0usize;
                let mut buf = [0u8; 8192];
                while consumed < input.len() {
                    let before_in = inner.total_in();
                    let before_out = inner.total_out();
                    let status = inner
                        .decompress(&input[consumed..], &mut buf, FlushDecompress::Sync)
                        .map_err(|e| CodecError::ZlibDecompress(e.to_string()))?;
                    let read = (inner.total_in() - before_in) as usize;
                    let written = (inner.total_out() - before_out) as usize;
                    consumed += read;
                    out.extend_from_slice(&buf[..written]);
                    if status == Status::StreamEnd || (read == 0 && written == 0) {
                        break;
                    }
                }
                Ok(Some(out))
            }
            Self::Zstd { decoder } => {
                use zstd::stream::raw::Operation;
                let mut out = Vec::with_capacity(chunk.len() * 4);
                let mut offset = 0usize;
                let mut buf = [0u8; 16384];
                loop {
                    let status = decoder.run_on_buffers(&chunk[offset..], &mut buf)?;
                    offset += status.bytes_read;
                    out.extend_from_slice(&buf[..status.bytes_written]);
                    if offset >= chunk.len() && status.bytes_written == 0 {
                        break;
                    }
                }
                Ok(Some(out))
            }
        }
    }
}

/// Stateful per-direction streaming compressor (`none`, `zlib-stream`, or `zstd-stream`).
pub enum StreamCompressor {
    None,
    Zlib(Compress),
    Zstd(zstd::stream::raw::Encoder<'static>),
}

impl StreamCompressor {
    pub fn new(mode: GatewayCompression) -> Result<Self, CodecError> {
        match mode {
            GatewayCompression::None => Ok(Self::None),
            GatewayCompression::ZlibStream => {
                Ok(Self::Zlib(Compress::new(Compression::fast(), true)))
            }
            GatewayCompression::ZstdStream => Ok(Self::Zstd(zstd::stream::raw::Encoder::new(3)?)),
        }
    }

    /// Compresses a single complete Gateway payload and flushes it so the peer
    /// can decompress it immediately while preserving the sliding window.
    pub fn compress_message(&mut self, payload: &[u8]) -> Result<Vec<u8>, CodecError> {
        match self {
            Self::None => Ok(payload.to_vec()),
            Self::Zlib(comp) => {
                let mut out = Vec::with_capacity(payload.len() + 16);
                let mut consumed = 0usize;
                let mut buf = [0u8; 8192];
                // 1. Feed all input bytes
                while consumed < payload.len() {
                    let before_in = comp.total_in();
                    let before_out = comp.total_out();
                    comp.compress(&payload[consumed..], &mut buf, FlushCompress::None)
                        .map_err(|e| CodecError::ZlibCompress(e.to_string()))?;
                    let read = (comp.total_in() - before_in) as usize;
                    let written = (comp.total_out() - before_out) as usize;
                    consumed += read;
                    out.extend_from_slice(&buf[..written]);
                }
                // 2. Emit Z_SYNC_FLUSH (0x00 0x00 0xff 0xff) and drain output buffer
                loop {
                    let before_out = comp.total_out();
                    let status = comp
                        .compress(&[], &mut buf, FlushCompress::Sync)
                        .map_err(|e| CodecError::ZlibCompress(e.to_string()))?;
                    let written = (comp.total_out() - before_out) as usize;
                    out.extend_from_slice(&buf[..written]);
                    if written < buf.len() || status == Status::StreamEnd {
                        break;
                    }
                }
                Ok(out)
            }
            Self::Zstd(enc) => {
                use zstd::stream::raw::Operation;
                let mut out = Vec::with_capacity(payload.len() + 32);
                let mut offset = 0usize;
                let mut buf = [0u8; 16384];
                while offset < payload.len() {
                    let status = enc.run_on_buffers(&payload[offset..], &mut buf)?;
                    offset += status.bytes_read;
                    out.extend_from_slice(&buf[..status.bytes_written]);
                }
                loop {
                    let mut out_buf = zstd::stream::raw::OutBuffer::around(&mut buf[..]);
                    let remaining = enc.flush(&mut out_buf)?;
                    out.extend_from_slice(out_buf.as_slice());
                    if remaining == 0 {
                        break;
                    }
                }
                Ok(out)
            }
        }
    }
}

/// Decodes a Gateway payload bytes slice into `serde_json::Value` according to `encoding`.
pub fn decode_payload(encoding: GatewayEncoding, bytes: &[u8]) -> Result<Value, CodecError> {
    match encoding {
        GatewayEncoding::Json => Ok(serde_json::from_slice(bytes)?),
        GatewayEncoding::Etf => etf_decode(bytes),
    }
}

/// Encodes a `serde_json::Value` into wire bytes according to `encoding`.
pub fn encode_payload(encoding: GatewayEncoding, value: &Value) -> Result<Vec<u8>, CodecError> {
    match encoding {
        GatewayEncoding::Json => Ok(serde_json::to_vec(value)?),
        GatewayEncoding::Etf => etf_encode(value),
    }
}

// =============================================================================
// Minimal Erlang External Term Format (ETF v131) Codec
// =============================================================================

const ETF_VERSION: u8 = 131;

/// Decodes Erlang External Term Format (v131) into `serde_json::Value`.
/// Large unsigned 64-bit integers (> 2^53) are decoded as decimal strings so
/// Discord Snowflakes never lose precision across the JS bridge.
pub fn etf_decode(bytes: &[u8]) -> Result<Value, CodecError> {
    if bytes.first().copied() != Some(ETF_VERSION) {
        return Err(CodecError::EtfDecode("missing ETF version byte 131".into()));
    }
    let mut cursor = 1usize;
    let val = read_etf_term(bytes, &mut cursor)?;
    Ok(val)
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, n: usize) -> Result<&'a [u8], CodecError> {
    if *cursor + n > bytes.len() {
        return Err(CodecError::EtfDecode("unexpected EOF".into()));
    }
    let slice = &bytes[*cursor..*cursor + n];
    *cursor += n;
    Ok(slice)
}

fn read_u8(b: &[u8], c: &mut usize) -> Result<u8, CodecError> {
    Ok(take(b, c, 1)?[0])
}
fn read_u16(b: &[u8], c: &mut usize) -> Result<u16, CodecError> {
    Ok(u16::from_be_bytes(take(b, c, 2)?.try_into().unwrap()))
}
fn read_u32(b: &[u8], c: &mut usize) -> Result<u32, CodecError> {
    Ok(u32::from_be_bytes(take(b, c, 4)?.try_into().unwrap()))
}
fn read_i32(b: &[u8], c: &mut usize) -> Result<i32, CodecError> {
    Ok(i32::from_be_bytes(take(b, c, 4)?.try_into().unwrap()))
}

fn atom_to_value(atom: &str) -> Value {
    match atom {
        "nil" | "null" => Value::Null,
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        other => Value::String(other.to_string()),
    }
}

fn read_etf_term(b: &[u8], c: &mut usize) -> Result<Value, CodecError> {
    let tag = read_u8(b, c)?;
    match tag {
        // SMALL_INTEGER_EXT
        97 => Ok(Value::Number(Number::from(read_u8(b, c)?))),
        // INTEGER_EXT
        98 => Ok(Value::Number(Number::from(read_i32(b, c)?))),
        // NEW_FLOAT_EXT
        70 => {
            let f = f64::from_be_bytes(take(b, c, 8)?.try_into().unwrap());
            Number::from_f64(f)
                .map(Value::Number)
                .ok_or_else(|| CodecError::EtfDecode("non-finite float".into()))
        }
        // ATOM_EXT / ATOM_UTF8_EXT
        100 | 118 => {
            let len = read_u16(b, c)? as usize;
            let s = std::str::from_utf8(take(b, c, len)?)
                .map_err(|e| CodecError::EtfDecode(e.to_string()))?;
            Ok(atom_to_value(s))
        }
        // SMALL_ATOM_EXT / SMALL_ATOM_UTF8_EXT
        115 | 119 => {
            let len = read_u8(b, c)? as usize;
            let s = std::str::from_utf8(take(b, c, len)?)
                .map_err(|e| CodecError::EtfDecode(e.to_string()))?;
            Ok(atom_to_value(s))
        }
        // NIL_EXT
        106 => Ok(Value::Array(Vec::new())),
        // STRING_EXT (list of bytes)
        107 => {
            let len = read_u16(b, c)? as usize;
            let raw = take(b, c, len)?;
            Ok(Value::Array(
                raw.iter()
                    .map(|&v| Value::Number(Number::from(v)))
                    .collect(),
            ))
        }
        // LIST_EXT
        108 => {
            let len = read_u32(b, c)? as usize;
            let mut items = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                items.push(read_etf_term(b, c)?);
            }
            let _tail = read_etf_term(b, c)?;
            Ok(Value::Array(items))
        }
        // BINARY_EXT
        109 => {
            let len = read_u32(b, c)? as usize;
            let raw = take(b, c, len)?;
            let s = String::from_utf8_lossy(raw).into_owned();
            Ok(Value::String(s))
        }
        // SMALL_BIG_EXT (used by Discord ETF for 64-bit Snowflakes!)
        110 => {
            let n = read_u8(b, c)? as usize;
            let sign = read_u8(b, c)?;
            let digits = take(b, c, n)?;
            if n <= 8 {
                let mut acc: u64 = 0;
                for (i, &d) in digits.iter().enumerate() {
                    acc |= (d as u64) << (i * 8);
                }
                if sign == 0 {
                    // Preserve 64-bit snowflakes (> 2^53 - 1) as decimal strings!
                    if acc > 9_007_199_254_740_991 {
                        Ok(Value::String(acc.to_string()))
                    } else {
                        Ok(Value::Number(Number::from(acc)))
                    }
                } else {
                    let signed = -(acc as i128);
                    if let Ok(i) = i64::try_from(signed) {
                        Ok(Value::Number(Number::from(i)))
                    } else {
                        Ok(Value::String(signed.to_string()))
                    }
                }
            } else {
                Err(CodecError::EtfDecode("unsupported >64-bit bignum".into()))
            }
        }
        // MAP_EXT
        116 => {
            let arity = read_u32(b, c)? as usize;
            let mut map = Map::with_capacity(arity.min(1024));
            for _ in 0..arity {
                let k = read_etf_term(b, c)?;
                let v = read_etf_term(b, c)?;
                let key_str = match k {
                    Value::String(s) => s,
                    Value::Number(n) => n.to_string(),
                    other => other.to_string(),
                };
                map.insert(key_str, v);
            }
            Ok(Value::Object(map))
        }
        // SMALL_TUPLE_EXT / LARGE_TUPLE_EXT
        104 | 105 => {
            let arity = if tag == 104 {
                read_u8(b, c)? as usize
            } else {
                read_u32(b, c)? as usize
            };
            let mut items = Vec::with_capacity(arity.min(1024));
            for _ in 0..arity {
                items.push(read_etf_term(b, c)?);
            }
            Ok(Value::Array(items))
        }
        other => Err(CodecError::EtfDecode(format!(
            "unsupported ETF tag {other}"
        ))),
    }
}

/// Encodes `serde_json::Value` into Erlang External Term Format (v131).
pub fn etf_encode(value: &Value) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::with_capacity(256);
    out.push(ETF_VERSION);
    write_etf_term(&mut out, value)?;
    Ok(out)
}

fn write_etf_term(out: &mut Vec<u8>, v: &Value) -> Result<(), CodecError> {
    match v {
        Value::Null => {
            out.push(119); // SMALL_ATOM_UTF8_EXT
            out.push(3);
            out.extend_from_slice(b"nil");
        }
        Value::Bool(b) => {
            let s = if *b {
                b"true".as_slice()
            } else {
                b"false".as_slice()
            };
            out.push(119);
            out.push(s.len() as u8);
            out.extend_from_slice(s);
        }
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                if u <= 255 {
                    out.push(97);
                    out.push(u as u8);
                } else if u <= i32::MAX as u64 {
                    out.push(98);
                    out.extend_from_slice(&(u as i32).to_be_bytes());
                } else {
                    out.push(110); // SMALL_BIG_EXT
                    let le = u.to_le_bytes();
                    let len = le.iter().rposition(|&b| b != 0).map_or(1, |i| i + 1);
                    out.push(len as u8);
                    out.push(0); // positive
                    out.extend_from_slice(&le[..len]);
                }
            } else if let Some(i) = n.as_i64() {
                if let Ok(i32v) = i32::try_from(i) {
                    out.push(98);
                    out.extend_from_slice(&i32v.to_be_bytes());
                } else {
                    out.push(110);
                    let mag = i.unsigned_abs();
                    let le = mag.to_le_bytes();
                    let len = le.iter().rposition(|&b| b != 0).map_or(1, |p| p + 1);
                    out.push(len as u8);
                    out.push(1); // negative
                    out.extend_from_slice(&le[..len]);
                }
            } else if let Some(f) = n.as_f64() {
                out.push(70);
                out.extend_from_slice(&f.to_be_bytes());
            } else {
                return Err(CodecError::EtfEncode("unsupported number".into()));
            }
        }
        Value::String(s) => {
            out.push(109); // BINARY_EXT
            let bytes = s.as_bytes();
            let _ = out.write_all(&(bytes.len() as u32).to_be_bytes());
            out.extend_from_slice(bytes);
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                out.push(106); // NIL_EXT
            } else {
                out.push(108); // LIST_EXT
                out.extend_from_slice(&(arr.len() as u32).to_be_bytes());
                for item in arr {
                    write_etf_term(out, item)?;
                }
                out.push(106); // proper list nil tail
            }
        }
        Value::Object(map) => {
            out.push(116); // MAP_EXT
            out.extend_from_slice(&(map.len() as u32).to_be_bytes());
            for (k, val) in map {
                out.push(109); // BINARY_EXT key
                let kb = k.as_bytes();
                out.extend_from_slice(&(kb.len() as u32).to_be_bytes());
                out.extend_from_slice(kb);
                write_etf_term(out, val)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn zlib_stream_independent_contexts_survive_drop_and_rewrite() {
        let mut upstream_comp = StreamCompressor::new(GatewayCompression::ZlibStream).unwrap();
        let mut proxy_decomp = StreamDecompressor::new(GatewayCompression::ZlibStream).unwrap();
        let mut proxy_comp = StreamCompressor::new(GatewayCompression::ZlibStream).unwrap();
        let mut client_decomp = StreamDecompressor::new(GatewayCompression::ZlibStream).unwrap();

        let frames = [
            json!({"op": 0, "s": 1, "t": "MESSAGE_CREATE", "d": {"id": "1", "content": "hello"}}),
            json!({"op": 0, "s": 2, "t": "MESSAGE_DELETE", "d": {"id": "1"}}),
            json!({"op": 0, "s": 3, "t": "MESSAGE_CREATE", "d": {"id": "2", "content": "world"}}),
        ];

        let mut received = Vec::new();
        for f in frames {
            let wire = upstream_comp
                .compress_message(&serde_json::to_vec(&f).unwrap())
                .unwrap();
            let plain = proxy_decomp.push_chunk(&wire).unwrap().unwrap();
            let parsed: Value = serde_json::from_slice(&plain).unwrap();
            if parsed["t"] == "MESSAGE_DELETE" {
                continue; // Drop frame cleanly!
            }
            let out_wire = proxy_comp
                .compress_message(&serde_json::to_vec(&parsed).unwrap())
                .unwrap();
            let client_plain = client_decomp.push_chunk(&out_wire).unwrap().unwrap();
            received.push(serde_json::from_slice::<Value>(&client_plain).unwrap());
        }
        assert_eq!(received.len(), 2);
        assert_eq!(received[0]["d"]["content"], "hello");
        assert_eq!(received[1]["d"]["content"], "world");
    }

    #[test]
    fn zstd_stream_independent_contexts_roundtrip() {
        let mut comp = StreamCompressor::new(GatewayCompression::ZstdStream).unwrap();
        let mut decomp = StreamDecompressor::new(GatewayCompression::ZstdStream).unwrap();
        for i in 1..=5 {
            let msg = format!(
                r#"{{"op":0,"s":{i},"t":"MESSAGE_CREATE","d":{{"content":"hello zstd {i}"}}}}"#
            );
            let wire = comp.compress_message(msg.as_bytes()).unwrap();
            let out = decomp.push_chunk(&wire).unwrap().unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), msg);
        }
    }

    #[test]
    fn etf_roundtrip_preserves_64bit_snowflakes_as_strings() {
        // Construct raw ETF map containing a 64-bit SMALL_BIG_EXT snowflake
        let snowflake: u64 = 1_346_069_614_634_864_772;
        let payload = json!({
            "op": 0,
            "t": "MESSAGE_CREATE",
            "d": {
                "id": snowflake,
                "content": "hello etf",
                "pinned": false,
                "edited_timestamp": null
            }
        });
        let encoded = etf_encode(&payload).unwrap();
        let decoded = etf_decode(&encoded).unwrap();
        assert_eq!(decoded["op"], 0);
        assert_eq!(decoded["t"], "MESSAGE_CREATE");
        // Snowflake > 2^53 is preserved accurately as string!
        assert_eq!(decoded["d"]["id"], "1346069614634864772");
        assert_eq!(decoded["d"]["content"], "hello etf");
        assert_eq!(decoded["d"]["pinned"], false);
        assert!(decoded["d"]["edited_timestamp"].is_null());
    }
}
