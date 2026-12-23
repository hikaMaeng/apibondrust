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

## 받아서 빌드하기

Rust 1.95 이상이 필요하다. Cargo는 ruvent의 `v0.3.0` 태그에서 크레이트를 받는다.

```sh
git clone https://github.com/hikaMaeng/apibondrust
cd apibondrust
cargo build --release --locked
```

## 실행

이벤트 서버, 워커, 게이트웨이 순서로 띄운다. 워커와 게이트웨이는 같은 설정 파일을 쓴다.

```sh
cargo install --git https://github.com/hikaMaeng/ruvent.git --tag v0.3.0 --locked ruvent-server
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
