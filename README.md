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

### 대용량 Chat 요청의 자동 동시 업로드

일반 OpenAI 클라이언트는 APIBond 전용 헤더를 보낼 필요가 없다. 게이트웨이가 요청을 받는 동안 워커가 추론 서버로 전송할 수 있는지 판단한다. 백엔드를 지정하지 않으면 워커가 기존 세션과 부하, 우선순위에 따라 선택한다. 세션 정보가 없으면 게이트웨이가 발급한 ID를 응답의 `X-ApiBond-Session-Id`에 담는다.

- LAN(192.168.0.0/16) 직결 요청과 등록된 프록시를 거쳐 APIBond 토큰 인증을 통과한 도메인 요청에 적용한다. 게이트웨이가 첫 조각에서 모델 접근 권한을 확인한 뒤 전송을 시작한다. 모델 제한이 있는 토큰도 허용된 모델을 쓸 때는 자동으로 적용된다.
- 쿼리 없는 `POST /v1/chat/completions`에 압축하지 않은 JSON과 `Content-Length`를 보낸다. 본문은 `events.inline_body_bytes`와 `events.part_bytes`를 모두 넘어야 한다. 기본값에서는 8 MiB를 초과해야 한다.
- 첫 조각에 최상위 `model` 값과 그 뒤의 쉼표가 들어가야 한다. 모델을 앞에 두면 긴 본문도 일찍 전송한다. `auto` 모델, RAW, 서버가 실행하는 MCP 도구, Modu 인증은 전체 확인 절차를 따른다.
- 상태를 저장하지 않는 텍스트와 지원되는 인라인 이미지에 적용한다. 후보 백엔드들이 OpenAI API를 지원하고 이미지 입력 허용 여부가 같아야 한다. `X-ApiBond-Backend`가 있으면 지정한 백엔드만 확인한다.
- 클라이언트가 실행할 도구의 정의나 구조화 출력 형식을 포함한 요청은 모든 후보가 그 기능을 지원할 때 동시 업로드한다.

**동시 업로드 중에는 전체 검증 전에 백엔드가 본문 일부를 받는다.** 게이트웨이는 JSON을 닫는 조각과 마지막 조각을 검사 뒤에 보낸다. 잘못된 JSON은 요청을 중단한다. 뒤늦게 본문에서 세션이나 파일 참조 등 다른 경로가 필요한 정보가 나오면 미완료 전송을 취소하고 전체 검사 결과로 처리한다. 마지막 조각을 보내기 시작한 요청은 자동 재전송하지 않는다.

| `X-ApiBond-Pipeline` | 동작 |
| --- | --- |
| 생략 | 조건이 맞으면 동시 업로드하고 나머지는 기존 경로로 처리한다. |
| `false` | 전체 검사를 마친 뒤에만 추론 서버로 보낸다. |
| `true` | LAN 직결에서만 명시 모드를 쓴다. 모델, 백엔드와 세션 헤더가 필요하다. 첫 필드가 모델이어야 하며 마지막 조각에서 JSON을 닫아야 한다. 조건에 맞지 않으면 오류를 반환한다. |

워커의 조각 저장용 메모리가 부족하면 파일에 모든 조각이 모일 때까지 기다린다. `/status`의 `events.parts.streaming_series`에서 메모리로 동시 업로드를 수행한 건수를 확인한다. [자동 선택 시험](tests/plans/gf-auto-upload-20261228.md)에서 측정 방법을 설명한다.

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
