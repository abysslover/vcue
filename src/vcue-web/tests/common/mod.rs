use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};

static E2E_LOCK: Mutex<()> = Mutex::new(());

pub fn base_temp_dir() -> &'static Path {
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    BASE.get_or_init(|| {
        std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
    })
    .as_path()
}

pub fn serial_guard() -> MutexGuard<'static, ()> {
    let _ = base_temp_dir();
    E2E_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn scratch_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = base_temp_dir();
    let dir = base.join(format!("vcue_web_e2e_{tag}_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

pub struct RawResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl RawResponse {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "invalid JSON (status {}): {e}; body={}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
}

pub fn send_http(
    port: u16,
    method: &str,
    target: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> RawResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect localhost server");
    let has_host = extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("host"));

    let mut req = format!("{method} {target} HTTP/1.1\r\n");
    if !has_host {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("Connection: close\r\n\r\n");

    stream.write_all(req.as_bytes()).expect("write request head");
    if !body.is_empty() {
        stream.write_all(body).expect("write request body");
    }
    stream.flush().expect("flush request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("response header separator");
    let head_str = std::str::from_utf8(&raw[..split]).expect("utf8 response headers");
    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    RawResponse {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

pub fn get_json(port: u16, target: &str) -> (u16, Value) {
    let r = send_http(port, "GET", target, &[], &[]);
    (r.status, r.json())
}

pub fn post_json(port: u16, target: &str, payload: &Value) -> (u16, Value) {
    let bytes = serde_json::to_vec(payload).expect("encode json");
    let r = send_http(
        port,
        "POST",
        target,
        &[("Content-Type", "application/json")],
        &bytes,
    );
    (r.status, r.json())
}

pub fn write_test_wav(path: &Path, freq_hz: f32) {
    let sr = 48_000u32;
    let total = sr as usize;
    let mut samples = vec![0.0f32; total];
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f32 / sr as f32;
        *s = (std::f32::consts::TAU * freq_hz * t).sin() * 0.3;
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write test wav");
}

pub const GEN09_V31_PLAN: &str = r#"# EP. Genesis Chapter 9 — Rainbow Covenant in the Clouds (v3.1)

- **Target Runtime**: 3m 40s (220s) / `ACT 1 ~ ACT 5`

## 2. Characters

| 캐릭터 | 드라이브 정본 ID / Ref # | 로컬 SSOT / 얼굴 마스터 | 창 9장 구간별 화면 연령 아크 | Era 1 복식 | 고정 음성 |
|---|---|---|---|---|---|
| **노아 (주연)** | `chr_era1_noah` / `Ref #01` | `noah` | 33세 → 950세 | 오트밀 갈색 생삼베 겉옷 | 저음 남성 |
| **셈 (주연)** | `chr_era1_shem` / `Ref #02` | `shem` | 20대 후반 → 60대 | 크림 생삼베 겉옷 | 중저음 남성 |
| **야벳 (조연)** | `chr_era1_japheth` / `Ref #01-J` | `japheth` | 20대 후반 → 30대 | 황토색 생삼베 겉옷 | 차분한 남성 |
| **함 (조연)** | `chr_era1_ham` / `Ref #01-H` | `ham` | 20대 후반 → 30대 | 숯갈색 생삼베 겉옷 | 들뜬 남성 |
| **하나님 음성** | — / `Ref #DIV-01` | `god` (`aniconic`) | 비시각화 | — | 장엄 음성 |
| **내레이션** | — / `Ref #NAR-01` | `narrator` | — | — | 해설 |

## 3. Visual Prompts

- `set_era1_E_stone_altar`: 비 갠 뒤 자연석 돌제단.
- `set_era1_F_noah_vineyard`: 한반도 산기슭 개간 포도밭과 목조 막사.

### 핵심 4컷 영문 프롬프트

- **ACT 2 (★ CLIMAX / Rainbow Covenant)**:
  `Wide majestic shot over an ancient mountain valley after rain with a luminous full rainbow above a field-stone altar.`

- **ACT 4 (Covering Love)**:
  `Warm dusk medium shot outside a timber shelter beside hillside grapevines. Shem and Japheth walk backward carrying a coarse hemp cloak.`

## 4. ACT 기반 타임라인

| ACT / 타임라인 | 원문 절 | 씬 구성 및 연출 | 외모 단계 | BGM |
|---|---|---|---|---|
| **ACT 1. New Earth Blessing** (`0:00~0:45`, 45초) | 창 9:1–7 | 제단 옆 푸른 대지와 경건히 서 있는 노아와 셈 | 노아 33세 | 잔잔한 현악 |
| **ACT 2. ★ CLIMAX — Rainbow Covenant** (`0:45~1:45`, 60초) | 창 9:8–17 | 먹구름 뒤 BGM 정적, 하나님 직접 음성과 거대한 무지개 | 노아 33세 | 정적 후 절정 |
| **ACT 3. Vineyard and Vulnerability** (`1:45~2:20`, 35초) | 창 9:18–22 | 포도덩굴을 가꾸는 노아, 토기 술잔과 그림자, 밖으로 나온 함 | 노아 33세 | 저음 현악 |
| **ACT 4. Walking Backward in Love** (`2:20~3:05`, 45초) | 창 9:23 | 마직 겉옷을 메고 얼굴을 돌린 채 뒷걸음질치는 셈과 야벳 | 셈/야벳 30대 | 따뜻한 화음 |
| **ACT 5. Blessing and Twilight at 950** (`3:05~3:40`, 35초) | 창 9:24–29 | 깨어난 노아의 선포와 축복, 350년 후 950세 임종과 황혼 | 백발 | 여운 |

## 5. 발화 구분 대본

### ACT 1 (`0:00~0:45`)
**[하나님 직접 음성 / Ref #DIV-01]**
- **KR**: "생육하고 번성하여 땅에 충만하라."
- **EN (WEB)**: "Be fruitful, and multiply, and replenish the earth."

### ACT 2 — ★ CLIMAX (`0:45~1:45`)
**[하나님 직접 음성 / Ref #DIV-01]**
- **KR**: "내가 내 무지개를 구름 속에 두었나니, 이것이 나의 세상과의 언약의 증거니라."
- **EN (WEB)**: "I have set my rainbow in the cloud, and it will be a sign of a covenant."

**[인물 대화]**
- **노아 (`Ref #01`, 33세)**: "셈아, 저 구름 사이의 무지개를 잊지 말아라."
  - **EN (WEB)**: "Shem, never forget that rainbow in the clouds."

### ACT 3 (`1:45~2:20`)
**[내레이션 / Ref #NAR-01]**
- **KR**: "노아가 농업을 시작하여 포도나무를 심었더니..."
- **EN (WEB)**: "Noah began to be a farmer, and planted a vineyard."

### ACT 4 (`2:20~3:05`)
**[인물 대화]**
- **셈 (`Ref #02`, 30대)**: "야벳, 이 옷을 함께 드세."
  - **EN (WEB)**: "Japheth, lift this garment with me."
- **야벳 (`Ref #01-J`, 30대)**: "얼굴을 돌리고 뒷걸음으로 들어갑시다."
  - **EN (WEB)**: "Let us turn our faces away and walk backward."

### ACT 5 (`3:05~3:40`)
**[노아 선포 (`Ref #01`)]**
- **KR**: "셈의 하나님 여호와를 찬송하리로다."
- **EN (WEB)**: "Blessed be Yahweh, the God of Shem."

**[내레이션 / Ref #NAR-01]**
- **KR**: "홍수 후에 노아가 삼백 오십년을 지내었고 향년이 구백 오십세에 죽었더라."
- **EN (WEB)**: "Noah lived three hundred fifty years after the flood."
"#;
