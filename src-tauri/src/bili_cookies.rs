use std::{
    fmt::Write,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SESSION_COOKIE_TTL: Duration = Duration::from_secs(12 * 3600);

const SHA256_INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

#[derive(Debug, Clone)]
pub struct BiliSessionCookies {
    pub buvid3: Option<String>,
    pub buvid4: Option<String>,
    pub b_nut: String,
    pub b_lsid: String,
    pub uuid: String,
    pub bili_ticket: Option<String>,
    pub bili_ticket_expires: Option<u64>,
    pub dede_user_id: Option<i64>,
    pub fetched_at: Option<Instant>,
    pub last_refresh_attempt: Option<Instant>,
}

impl BiliSessionCookies {
    pub fn new_local() -> Self {
        let now_ms = current_unix_millis();
        let b_nut = (now_ms / 1000).to_string();
        Self {
            buvid3: None,
            buvid4: None,
            b_nut,
            b_lsid: generate_b_lsid(now_ms),
            uuid: generate_uuid(now_ms),
            bili_ticket: None,
            bili_ticket_expires: None,
            dede_user_id: None,
            fetched_at: None,
            last_refresh_attempt: None,
        }
    }

    pub fn is_fresh(&self) -> bool {
        self.buvid3.is_some()
            && self.bili_ticket.is_some()
            && self
                .fetched_at
                .is_some_and(|t| t.elapsed() < SESSION_COOKIE_TTL)
    }

    pub fn can_attempt_refresh(&self, cooldown: Duration) -> bool {
        self.last_refresh_attempt
            .is_none_or(|t| t.elapsed() >= cooldown)
    }

    pub fn regenerate_b_lsid(&mut self) {
        self.b_lsid = generate_b_lsid(current_unix_millis());
    }

    pub fn build_cookie_string(&self, encoded_sessdata: &str) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(10);
        if let Some(buvid3) = self.buvid3.as_deref().filter(|s| !s.is_empty()) {
            parts.push(format!("buvid3={buvid3}"));
        }
        if let Some(buvid4) = self.buvid4.as_deref().filter(|s| !s.is_empty()) {
            parts.push(format!("buvid4={buvid4}"));
        }
        parts.push(format!("b_nut={}", self.b_nut));
        parts.push(format!("b_lsid={}", self.b_lsid));
        parts.push(format!("_uuid={}", self.uuid));
        if let Some(ticket) = self.bili_ticket.as_deref().filter(|s| !s.is_empty()) {
            parts.push(format!("bili_ticket={ticket}"));
        }
        if let Some(expires) = self.bili_ticket_expires {
            parts.push(format!("bili_ticket_expires={expires}"));
        }
        parts.push("CURRENT_FNVAL=4048".to_string());

        if !encoded_sessdata.is_empty() {
            if let Some(mid) = self.dede_user_id.filter(|&m| m > 0) {
                parts.push(format!("DedeUserID={mid}"));
            }
            parts.push(format!("SESSDATA={encoded_sessdata}"));
        }

        parts.join("; ")
    }
}

pub fn current_unix_millis() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    u64::try_from(millis).unwrap_or(u64::MAX)
}

pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn generate_b_lsid(now_ms: u64) -> String {
    let prefix: u32 = rand::random_range(0..=u32::MAX);
    format!("{prefix:08X}_{now_ms:X}")
}

fn generate_uuid(now_ms: u64) -> String {
    const HEX_CHARS: &[u8; 16] = b"0123456789ABCDEF";
    fn random_hex_part(len: usize) -> String {
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let idx = rand::random_range(0..HEX_CHARS.len());
            s.push(HEX_CHARS[idx] as char);
        }
        s
    }
    let tail = now_ms % 100_000;
    format!(
        "{}-{}-{}-{}-{}{tail:05}infoc",
        random_hex_part(8),
        random_hex_part(4),
        random_hex_part(4),
        random_hex_part(4),
        random_hex_part(12),
    )
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 9 + (64 - ((data.len() + 9) % 64)) % 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut state = SHA256_INIT;
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (idx, &word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[idx] = u32::from_be_bytes(word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    let mut out = [0u8; 32];
    for (idx, word) in state.iter().enumerate() {
        out[idx * 4..(idx + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(64 + msg.len());
    let mut outer = Vec::with_capacity(64 + 32);
    for byte in key_block {
        inner.push(byte ^ 0x36);
        outer.push(byte ^ 0x5c);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha256(&inner);
    outer.extend_from_slice(&inner_hash);
    let digest = sha256(&outer);

    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub fn aid_to_bvid(aid: i64) -> Option<String> {
    const XOR_CODE: u64 = 23_442_827_791_579;
    const MAX_AID: u64 = 1u64 << 51;
    const ALPHABET: &[u8; 58] = b"FcwAPNKTMug3GV5Lj7EJnHpWsx4tb8haYeviqBz6rkCy12mUSDQX9RdoZf";
    const ENCODE_MAP: [usize; 9] = [8, 7, 0, 5, 1, 3, 2, 4, 6];

    if aid <= 0 {
        return None;
    }
    let aid_u64 = u64::try_from(aid).ok()?;
    if aid_u64 >= MAX_AID {
        return None;
    }

    let mut tmp = (MAX_AID | aid_u64) ^ XOR_CODE;
    let mut chars = [b' '; 9];
    for &idx in &ENCODE_MAP {
        let rem = usize::try_from(tmp % 58).ok()?;
        chars[idx] = ALPHABET[rem];
        tmp /= 58;
    }

    let suffix = std::str::from_utf8(&chars).ok()?;
    Some(format!("BV1{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::{BiliSessionCookies, aid_to_bvid, hmac_sha256_hex, sha256};
    use std::fmt::Write;

    #[test]
    fn sha256_matches_standard_vector() {
        let digest = sha256(b"abc");
        let mut hex = String::with_capacity(64);
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hmac_sha256_matches_bili_ticket_vector() {
        assert_eq!(
            hmac_sha256_hex(b"XgwSnGZ1p", b"ts1700000000"),
            "bb79f0d980ffbb51597aa1a3e8b55603025cc1322ac766f4c1a98852e6182514"
        );
    }

    #[test]
    fn aid_to_bvid_matches_known_videos() {
        assert_eq!(aid_to_bvid(2), Some("BV1xx411c7mD".to_string()));
        assert_eq!(aid_to_bvid(170_001), Some("BV17x411w7KC".to_string()));
        assert_eq!(
            aid_to_bvid(115_989_601_589_940),
            Some("BV1ch61BcEsJ".to_string())
        );
        assert_eq!(aid_to_bvid(0), None);
        assert_eq!(aid_to_bvid(-1), None);
    }

    #[test]
    fn build_cookie_string_handles_empty_and_logged_in_sessdata() {
        let mut cookies = BiliSessionCookies::new_local();
        cookies.buvid3 = Some("buvid3-val".to_string());
        cookies.buvid4 = Some("buvid4-val".to_string());
        cookies.bili_ticket = Some("ticket-val".to_string());
        cookies.bili_ticket_expires = Some(1_700_000_000);
        cookies.dede_user_id = Some(12345);

        let anon = cookies.build_cookie_string("");
        assert!(anon.contains("buvid3=buvid3-val"));
        assert!(anon.contains("buvid4=buvid4-val"));
        assert!(anon.contains("bili_ticket=ticket-val"));
        assert!(anon.contains("bili_ticket_expires=1700000000"));
        assert!(anon.contains("CURRENT_FNVAL=4048"));
        assert!(!anon.contains("SESSDATA="));
        assert!(!anon.contains("DedeUserID="));

        let logged_in = cookies.build_cookie_string("abc%2C123");
        assert!(logged_in.contains("DedeUserID=12345"));
        assert!(logged_in.contains("SESSDATA=abc%2C123"));
    }
}
