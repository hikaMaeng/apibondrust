# apibondrust

OpenAI Chat·Anthropic Messages·Responses·Embeddings 요청을 여러 추론 서버로 나누는 중계기 [apibond](../apibond)를
이벤트 서버 라이브러리 [ruvent](../ruvent)(개편 계획 v4.9) 위에 **게이트웨이와 워커로 분해해** 다시 세운 것이다.
ruvent 개편을 실제 적용에서 검증하는 프로젝트이기도 하다.

```text
client ─HTTP─► apibond-gateway ──CALL(착수용, 요청 채널)──► ruvent-server(들) ──타입 참여·창──► apibond-worker ─HTTP─► 추론 서버
               (인증·경로·본문·세션 id)     ◄── 조각 + 결과(발송, 같은 요청 채널: UUIDv7) ──    (착수 시점 라우팅·중계)
```

| 문서 | 내용 |
| --- | --- |
| [docs/overview.md](docs/overview.md) | 무엇을, 왜: 사용자 개념과 v4.9 대응, 원본과 달라진 점 |
| [docs/architecture.md](docs/architecture.md) | 구조: 크레이트·폴더, 이벤트와 payload, 상태 선언 |
| [docs/usage.md](docs/usage.md) | 설정과 실행 |
| [docs/testing.md](docs/testing.md) | 시험 지도, 인수와 측정 실행법, 보고서 |

## 빠른 실행

```sh
cargo build --release
# 이벤트 서버(ruvent 저장소에서)
cargo run --release -p ruvent-server -- deploy/ruvent-server.example.json
# 워커와 게이트웨이(같은 설정 파일)
APIBOND_EVENTS_TOKEN=apibond-secret-change-me target/release/apibond-worker  --config apibond.json
APIBOND_EVENTS_TOKEN=apibond-secret-change-me target/release/apibond-gateway --config apibond.json
```

## 검증

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

실제 프로세스 인수와 원본 대비 측정은 [docs/testing.md](docs/testing.md).
