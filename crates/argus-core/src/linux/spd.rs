//! SPD minimum times (picoseconds), not controller cycle counts.
//! LPDDR5 byte layout follows coreboot util/spd_tools/src/spd_gen/lp5.go.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Profile {
    pub device: String,
    pub verified: bool,
    pub minimum_ps: Vec<(String, u32)>,
}

pub(super) fn parse(device: String, b: &[u8]) -> Option<Profile> {
    if b.len() < 128 || b[1] >> 4 != 1 {
        return None;
    }
    let le = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as u32;
    let mut times = Vec::new();
    let mut add = |name: &str, ps: u32| {
        if ps > 0 && ps < 2_000_000 {
            times.push((name.to_owned(), ps));
        }
    };
    let verified = match b[2] {
        0x13 | 0x15 if b[17] == 0 => {
            let valid = check_block(&b[..128]);
            // Some soldered-down and LPCAMM firmware images omit the CRC.
            if !valid && le(126) != 0 {
                return None;
            }
            for (name, i, fine) in [
                ("tCK", 18, 125),
                ("tAA", 24, 123),
                ("tRCD", 26, 122),
                ("tRPab", 27, 121),
                ("tRPpb", 28, 120),
            ] {
                if b[i] != 0 && b[i] != 255 {
                    let ps = 125 * i32::from(b[i]) + i32::from(b[fine] as i8);
                    if ps > 0 {
                        add(name, ps as u32);
                    }
                }
            }
            add("tRFCab", le(29) * 125);
            add("tRFCpb", le(31) * 125);
            valid
        }
        0x12 if b.len() >= 512 && check_block(&b[..512]) => {
            for (name, i) in [
                ("tCK", 20),
                ("tAA", 30),
                ("tRCD", 32),
                ("tRP", 34),
                ("tRAS", 36),
                ("tRC", 38),
                ("tWR", 40),
            ] {
                if le(i) != 65535 {
                    add(name, le(i));
                }
            }
            add("tRFC1", le(42) * 1000);
            true
        }
        _ => return None,
    };
    if times.len() < 4
        || !times
            .iter()
            .any(|(n, v)| n == "tCK" && (100..=5000).contains(v))
    {
        return None;
    }
    Some(Profile {
        device,
        verified,
        minimum_ps: times,
    })
}

#[test]
fn lp5_fine_offsets_missing_crc_and_corruption() {
    let mut b = [0u8; 128];
    b[1] = 16;
    b[2] = 0x15;
    b[18] = 8;
    b[125] = 193;
    b[24] = 173;
    b[123] = 182;
    b[26] = 144;
    b[27] = 168;
    b[28] = 144;
    let p = parse("0-0050".into(), &b).unwrap();
    assert!(!p.verified);
    assert_eq!(p.minimum_ps[0].1, 937);
    assert_eq!(p.minimum_ps[1].1, 21551);
    let crc = crc16(&b[..126]);
    b[126..].copy_from_slice(&crc.to_le_bytes());
    assert!(parse(String::new(), &b).unwrap().verified);
    b[28] ^= 1;
    assert!(parse(String::new(), &b).is_none());
}
#[test]
fn ddr5_requires_full_crc() {
    let mut b = [0u8; 512];
    b[1] = 16;
    b[2] = 18;
    for (i, v) in [
        (20, 416u16),
        (30, 16000),
        (32, 16000),
        (34, 16000),
        (36, 32000),
    ] {
        b[i..i + 2].copy_from_slice(&v.to_le_bytes());
    }
    assert!(parse(String::new(), &b[..128]).is_none());
    let crc = crc16(&b[..510]);
    b[510..].copy_from_slice(&crc.to_le_bytes());
    let p = parse(String::new(), &b).unwrap();
    assert!(p.verified);
    assert_eq!(p.minimum_ps[4].1, 32000);
}

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0x0000;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn check_block(block: &[u8]) -> bool {
    if !matches!(block.len(), 128 | 512) {
        return false;
    }
    if block.iter().all(|&b| b == 0x00) || block.iter().all(|&b| b == 0xFF) {
        return false;
    }
    let (payload, trailer) = block.split_at(block.len() - 2);
    let expected = u16::from_le_bytes([trailer[0], trailer[1]]);
    crc16(payload) == expected
}

#[cfg(test)]
mod tests {
    use super::{check_block, crc16};

    fn make_valid_block<const N: usize>(seed: u8) -> [u8; N] {
        let mut block = [0u8; N];
        for (i, byte) in block[..N - 2].iter_mut().enumerate() {
            *byte = seed.wrapping_add(i as u8);
        }
        let crc = crc16(&block[..N - 2]).to_le_bytes();
        block[N - 2] = crc[0];
        block[N - 1] = crc[1];
        block
    }

    #[test]
    fn crc16_known_vectors() {
        assert_eq!(crc16(b""), 0x0000);
        assert_eq!(crc16(&[0x00]), 0x0000);
        assert_eq!(crc16(&[0x01]), 0x1021);
        assert_eq!(crc16(b"123456789"), 0x31C3);
    }

    #[test]
    fn check_block_accepts_valid_128_and_512() {
        let block128 = make_valid_block::<128>(0x23);
        let block512 = make_valid_block::<512>(0x5A);
        assert!(check_block(&block128));
        assert!(check_block(&block512));
    }

    #[test]
    fn check_block_verifies_little_endian_crc() {
        let mut block = [0u8; 128];
        block[125] = 0x01;
        block[126] = 0x21;
        block[127] = 0x10;
        assert!(check_block(&block));

        block[126] = 0x10;
        block[127] = 0x21;
        assert!(!check_block(&block));
    }

    #[test]
    fn check_block_rejects_corruption() {
        let mut block128 = make_valid_block::<128>(0x11);
        block128[0] ^= 0x01;
        assert!(!check_block(&block128));

        let mut block512 = make_valid_block::<512>(0x77);
        block512[511] ^= 0x80;
        assert!(!check_block(&block512));
    }

    #[test]
    fn check_block_rejects_invalid_lengths() {
        for len in [0, 2, 64, 127, 129, 256, 511, 513] {
            let mut block = vec![0xA5u8; len];
            if len >= 2 {
                let crc = crc16(&block[..len - 2]).to_le_bytes();
                block[len - 2] = crc[0];
                block[len - 1] = crc[1];
            }
            assert!(!check_block(&block));
        }
    }

    #[test]
    fn check_block_rejects_all_zero_and_all_ff() {
        assert!(!check_block(&[0x00u8; 128]));
        assert!(!check_block(&[0x00u8; 512]));
        assert!(!check_block(&[0xFFu8; 128]));
        assert!(!check_block(&[0xFFu8; 512]));
    }
}
