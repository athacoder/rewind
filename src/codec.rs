//! Bytes on disk. Every record carries its length and a checksum, because a crash can leave half.

use crate::value::{Row, Value};

#[derive(Default)]
pub struct Enc(pub Vec<u8>);

impl Enc {
    pub fn u64(&mut self, v: u64) {
        // Small numbers are common, so use one byte for each seven bits.
        let mut v = v;
        while v >= 128 {
            self.0.push(v as u8 | 128);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    pub fn i64(&mut self, v: i64) {
        self.u64(((v << 1) ^ (v >> 63)) as u64);
    }
    pub fn i128(&mut self, v: i128) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.u64(b.len() as u64);
        self.0.extend_from_slice(b);
    }
    pub fn value(&mut self, v: &Value) {
        match v {
            Value::Null => self.0.push(0),
            Value::Bool(b) => self.0.push(1 + *b as u8),
            Value::Int(i) => {
                self.0.push(3);
                self.i64(*i);
            }
            Value::Str(s) => {
                self.0.push(4);
                self.bytes(s.as_bytes());
            }
        }
    }
    pub fn row(&mut self, r: &Row) {
        self.u64(r.len() as u64);
        r.iter().for_each(|v| self.value(v));
    }
}

/// `None` from any method means that the bytes are damaged.
pub struct Dec<'a>(pub &'a [u8]);

impl<'a> Dec<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    pub fn u64(&mut self) -> Option<u64> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let b = self.take(1)?[0];
            v |= ((b & 127) as u64) << shift;
            if b < 128 {
                return Some(v);
            }
        }
        None
    }
    pub fn i64(&mut self) -> Option<i64> {
        let v = self.u64()?;
        Some((v >> 1) as i64 ^ -((v & 1) as i64))
    }
    pub fn i128(&mut self) -> Option<i128> {
        Some(i128::from_le_bytes(self.take(16)?.try_into().ok()?))
    }
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u64()? as usize;
        self.take(n)
    }
    pub fn value(&mut self) -> Option<Value> {
        Some(match self.take(1)?[0] {
            0 => Value::Null,
            1 => Value::Bool(false),
            2 => Value::Bool(true),
            3 => Value::Int(self.i64()?),
            4 => Value::Str(std::str::from_utf8(self.bytes()?).ok()?.into()),
            _ => return None,
        })
    }
    pub fn row(&mut self) -> Option<Row> {
        let n = self.u64()?;
        (0..n).map(|_| self.value()).collect()
    }
}

const CRC: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |c, b| CRC[((c ^ *b as u32) & 255) as usize] ^ (c >> 8))
}

/// length, checksum, body
pub fn frame(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32(body).to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// The first whole record, and how many bytes it takes up.
pub fn unframe(data: &[u8]) -> Option<(&[u8], usize)> {
    let (head, rest) = data.split_at_checked(8)?;
    let len = u32::from_le_bytes(head[..4].try_into().unwrap()) as usize;
    let body = rest.get(..len)?;
    // An empty record is what a hole full of zeros looks like.
    let ok = len > 0 && crc32(body) == u32::from_le_bytes(head[4..].try_into().unwrap());
    ok.then_some((body, 8 + len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Rng;

    #[test]
    fn values_survive() {
        let mut e = Enc::default();
        let ints = [0, 1, -1, 63, -64, 64, i64::MAX, i64::MIN];
        let mut row: Vec<Value> = ints.map(Value::Int).to_vec();
        row.extend([Value::Null, Value::Bool(true), Value::Bool(false), "नमस्ते".into()]);
        let row: Row = row.into();
        e.row(&row);
        e.i128(-5);
        let mut d = Dec(&e.0);
        assert_eq!(d.row(), Some(row));
        assert_eq!(d.i128(), Some(-5));
        assert!(d.0.is_empty());
    }

    #[test]
    fn damage_is_noticed() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let good = frame(b"a record of some length");
        assert!(unframe(&good).is_some());
        assert!(unframe(&[0; 64]).is_none());
        for cut in 0..good.len() {
            assert!(unframe(&good[..cut]).is_none());
        }
        let mut rng = Rng::new(1);
        for _ in 0..500 {
            let mut bad = good.clone();
            let at = rng.below(bad.len() as u64) as usize;
            bad[at] ^= 1 << rng.below(8);
            assert!(unframe(&bad).is_none(), "byte {at}");
        }
    }
}
