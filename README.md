# apibondrust

OpenAI Chat, Anthropic Messages, Responses, Embeddings 요청을 여러 추론 서버로 나눠 보내는 중계기다. 한 프로세스로 된
원본 [apibond](https://github.com/hikaMaeng/apibond)를 이벤트 서버 라이브러리 [ruvent](https://github.com/hikaMaeng/ruvent)
위에서 게이트웨이와 워커로 나눠 다시 만들었다. ruvent를 실제 서비스에 적용해 보는 첫 응용이기도 하다.

```text
클라이언트 ─HTTP─► apibond-gateway ──요청(착수용, 요청마다 새 채널)──► ruvent-server ──타입 참여──► apibond-worker ─HTTP─► 추론 서버
                   인증 · 경로 · 본문 · 세션 id   ◄── 스트리밍 조각 + 결과(발송, 같은 채널) ──   착수할 때 추론 서버 선택 · 중계
```

| 프로그램 | 하는 일 |
| --- | --- |
| `apibond-gateway` | 클라이언트의 HTTP 요청을 받는 프록시. 요청마다 UUIDv7 채널을 만들어 먼저 구독한 뒤 그 채널에 요청을 착수용 이벤트로 등록한 뒤 같은 채널로 오는 조각을 클라이언트에 그대로 흘림 |
| `apibond-worker` | 타입으로 참여한 워커. 착수하는 순간 세션 표와 부하를 보고 추론 서버를 고른다. 응답은 조각 단위로 같은 채널에 발송 |
| `ruvent-server` | 이벤트 서버(ruvent 저장소의 실행 파일). 메모리에만 두며 재시작하면 받은 이벤트를 모두 잊음 |

게이트웨이는 여러 대로 띄울 수 있다. 세션과 리소스 소유권을 기록하는 워커 서버는 한 대를 전제로 한다.
게이트웨이는 응답 조각을 번호순으로 재조립하고, 워커는 요청 본문 시리즈의 조각을 인덱스로 모은다.
추론 서버가 모두 차 있으면 503으로 바로 답하지 않는다. 요청이 이벤트 서버에서 호출 기한까지 기다린다.

## 대용량 요청

게이트웨이는 길이를 아는 JSON을 한 버퍼에 모은다. 큰 요청은 수신 중에 완성한 조각부터 워커로 보낸다. 기본 경로는 전체 본문과 요청 권한을 확인한 뒤 마지막 조각과 호출을 등록한다. 모델 접근 권한이 제한된 토큰은 모델을 확인하기 전까지 조각도 보내지 않는다. 요청을 거절하거나 연결이 끊기면 게이트웨이가 워커에 조각 폐기를 요청한다.

단일 워커에서 `events.part_memory_bytes`를 지정하면 워커가 요청 전체를 담을 공간을 먼저 예약한다. 예산이 부족하면 해당 요청의 조각은 모두 파일로 저장한다. 메모리에만 있던 조각은 워커가 강제 종료되면 사라진다. 여러 프로세스가 조각을 나눠 받는 경우 기본값 0과 공유 폴더를 사용한다. `/status`의 `events.parts`에서 예산, 예약량, 메모리와 파일로 각각 처리한 요청 수를 확인할 수 있다.

### 워커가 수신과 동시에 추론 서버로 보내는 방법

신뢰하는 LAN 클라이언트에서 모델과 백엔드를 미리 지정할 수 있으면 큰 Chat Completions 요청에 다음 헤더를 추가한다. 아래 값은 GF에서 쓰는 한 가지 예다.

```http
POST /v1/chat/completions HTTP/1.1
Content-Type: application/json
X-ApiBond-Pipeline: true
X-ApiBond-Model: qwen4-35b
X-ApiBond-Backend: qwen-tuf
X-Session-Id: project-42
```

- HTTP 클라이언트가 실제 바이트 수로 `Content-Length`를 보내야 한다. 본문 길이는 `events.inline_body_bytes`와 `events.part_bytes`를 모두 넘어야 한다. 기본 설정에서는 8 MiB 초과다.
- 압축하지 않은 JSON 객체의 첫 필드를 `"model":"qwen4-35b"`처럼 헤더와 같은 이름으로 쓴다. 첫 조각에 모델 필드와 다음 쉼표까지 들어가야 하고 객체를 닫는 중괄호는 마지막 조각에 있어야 한다.
- 상태를 저장하지 않는 텍스트 대화와 지원되는 인라인 이미지에 사용한다. 파일 참조, 자동 모델 선택, 서버가 실행하는 MCP 도구, RAW, Modu 인증, 모델 접근이 제한된 토큰에는 기본 경로를 사용한다.

이 방식은 업로드 중부터 백엔드 연결과 처리 자리를 사용한다. 워커가 마지막 조각을 보내기 전에 게이트웨이가 전체 본문을 검사한다. 검사에 실패하면 전송을 중단하지만 **백엔드에 먼저 전달한 내용은 회수할 수 없다.** 입력 전체를 승인한 뒤에만 전달해야 하는 요청은 이 헤더를 생략한다. 검증 오류가 나도 게이트웨이는 다른 경로로 자동 재전송하지 않는다.

저장 예산이 부족하면 워커는 파일에 모든 조각이 모일 때까지 기다린다. `/status`의 `events.parts.streaming_series`는 `memory_series` 중 동시 업로드 경로에서 마지막 조각까지 읽은 건수다. [실측 방법](tests/plans/gf-pipeline-20261228.md)에 두 경로를 비교하는 절차가 있다.

## Ruvent 연결 풀

Ruvent v0.4.1은 서버 한 대에 접속하는 모든 게이트웨이와 워커의 연결을 합산한다. 기본 설정에서 전체 한도는 2,048개다. 현재 연결 수가 1,792개에 이르면 확장을 거절해 기본 연결과 재접속에 256개를 남긴다. 서버 설정은 [예제](deploy/ruvent-server.example.json)의 `connection.max_connections`와 `connection.reserved_connections`에서 바꾼다.

게이트웨이는 서버마다 요청 전송과 응답 구독에 기본 연결을 하나씩 둔다. 일반 호출은 유휴 연결 쌍을 먼저 쓰고, 응답을 마칠 때까지 같은 쌍을 쓴다. 워커는 작업과 취소 감시에 기본 연결을 하나씩 둔다. 스트리밍 응답과 큰 응답의 조각은 호출을 배정한 서버의 전송 풀로 보내며, 조각 등록을 확인한 뒤 작업 연결로 완료를 알린다. 백엔드 실행 한도는 그대로 유지한다.

두 프로세스는 시작할 때 서버마다 추가 연결 6개를 각각 요청한다. 게이트웨이에서는 3쌍, 워커에서는 전송용 6개다. 빈 연결이 없으면 확장을 시도한다. 서버가 거절하거나 연결 준비가 늦으면 진행 중인 요청 수와 미확인 바이트를 고려해 기존 연결을 공유한다. 확장 연결을 하나도 쓸 수 없으면 기본 연결을 쓴다.

[APIBond 설정](apibond.example.json)에서 `events.pool_idle_secs`는 확장 연결을 회수하기 전 대기 시간이다. 기본값은 60초다. `events.pool_max_lanes`는 풀별 상한이며 게이트웨이는 쌍 단위, 워커는 서버별 전송 연결 단위로 센다. 0으로 두면 기본 연결만 쓴다. 게이트웨이 통계는 `/healthz`의 `event_pool`, 워커 통계는 `/status`의 `events.reply_pools`에서 확인한다.

## 받아서 빌드하기

Rust 1.95 이상이 필요하다. Cargo는 ruvent의 `v0.4.1` 태그에서 크레이트를 받는다.

```sh
git clone https://github.com/hikaMaeng/apibondrust
cd apibondrust
cargo build --release --locked
```

## 실행

이벤트 서버, 워커, 게이트웨이 순서로 띄운다. 워커와 게이트웨이는 같은 설정 파일을 쓴다.

```sh
cargo install --git https://github.com/hikaMaeng/ruvent.git --tag v0.4.1 --locked ruvent-server
ruvent-server deploy/ruvent-server.example.json
# 워커와 게이트웨이는 각각 다른 터미널에서 실행한다.
APIBOND_EVENTS_TOKEN=apibond-secret-change-me target/release/apibond-worker  --config apibond.example.json
APIBOND_EVENTS_TOKEN=apibond-secret-change-me target/release/apibond-gateway --config apibond.example.json
```

설정 항목과 추론 서버 목록 쓰는 법은 [docs/usage.md](docs/usage.md)에 있다.
Windows 운영 설치는 [배포 절차](deploy/README.md)를, 모델별 통계는 [대시보드 문서](dashboard/apps/dashboard/docs/model-statistics.md)를 참고한다.

## 검증

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

| 무엇 | 결과 | 기록 |
| --- | --- | --- |
| 단위 · 통합 시험(ruvent 5.1) | 68개 통과, 0개 실패 | `tests/reports/unit/20261126_220119.txt` |
| 실제 프로세스 인수 시험 | 최종 7/7. 같은 판본의 첫 두 실행은 2/7이었고 원인 미확인 | `tests/reports/acceptance/` |
| 원본 대비 측정(2026-11-25) | 1 KiB, 동시 64: p50 1.311 → 1.857 ms, 처리량 25572 → 20472 req/s. 16 MiB, 동시 64: 처리량 57.7 → 13.3 req/s | `tests/reports/performance/20261125_220425-compare.md` |

큰 본문에서 느린 이유는 원본이 본문을 상위 서버로 바로 흘리는 데 비해, 여기서는 게이트웨이 → 이벤트 서버 → 워커로 옮기고
8 MiB가 넘으면 조각으로 나누기 때문이다. 위 측정값은 이벤트 서버가 저널을 쓰던 때의 것이다. 단계별 시간은 재지 않았다. 인수 시험과 측정을 돌리는 방법은
[docs/testing.md](docs/testing.md)에 있다.

## 문서

| 문서 | 내용 |
| --- | --- |
| [docs/overview.md](docs/overview.md) | 무엇을 왜 나눴나, 원본과 달라진 점 |
| [docs/architecture.md](docs/architecture.md) | 크레이트와 폴더, 이벤트와 payload, 상태 |
| [docs/usage.md](docs/usage.md) | 설정과 실행 |
| [docs/testing.md](docs/testing.md) | 시험 지도, 인수와 측정 실행법, 보고서 |
