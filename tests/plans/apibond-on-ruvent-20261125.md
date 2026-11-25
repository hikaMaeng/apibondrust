# 시험 계획: ruvent v4.6 위의 apibond 실증

작성: 2026-11-25. 근거: `F:\dev\ruvent\docs\proposals\apibond-on-ruvent.md` 1장(사용자 원문), `library-overhaul.md` v4.6(2.3 생산, 2.4 창, 2.8 결과 경로·서버 선택, 2.9 SDK, 3장 대용량).

## 목표

원본 apibond의 계약이 프록시(게이트웨이)·워커 분해 뒤에도 지켜지고, v4.6 개념(요청 = 착수용 이벤트, 창으로 받는 워커, 착수 시점 라우팅, 조각 = 발송 이벤트, 결과·실패 = 응답 채널 착수용 이벤트, 독립 서버 여러 대)이 실제 프로세스에서 동작함을 보인다.

## 환경과 전제

- Windows, Rust 1.96, 루프백 TCP. ruvent `F:\dev\ruvent` HEAD `197c79d`(path 의존).
- 가짜 추론 서버만 쓴다. 실제 모델 호출은 없다. 전송 측정은 추론 성능이 아니다.
- 원본 apibond `F:\dev\apibond` release 바이너리를 같은 가짜 상위 서버에서 비교 대상으로 쓴다.

## 경우와 기대 결과

| 경우 | 수단 | 기대 결과 |
| --- | --- | --- |
| 원본 계약 이식 | `crates/apibond-testkit/tests/*.rs`(엔진 프로세스 안, SDK `Local`) | Chat·Messages·Responses·Embeddings, 스트리밍·비스트리밍, 세션 고정, 상태 소유 409, 실패 상태(502/504), 본문 한도·예산, 인증 범위가 원본과 같은 상태·봉투로 답한다. 바뀐 기대는 시험 주석에 근거와 함께 적는다 |
| 대용량 | 20 MiB JSON, 3 MB 업로드 | 조각 시리즈로 가서 바이트가 같고, 소비된 시리즈는 지워진다 |
| 정상 요청 | 실제 프로세스 셋 | 네 API 모두 200, `x-apibond-backend` |
| 스트리밍 순서 | 500 이벤트 SSE | 순서 그대로, 처음·끝 틀 유지 |
| 세션 고정 | 20 세션 × 3, 발급 세션 재사용 | 세션마다 백엔드 불변, 두 백엔드 모두 사용 |
| 백엔드 다운 | 가짜 서버 중지 | 502 봉투, 다른 백엔드 재실행 없음, 다음 요청은 다른 백엔드로 200 |
| 이벤트 서버 정상 재시작 | 진행 중 20건(지연 2.5초) 중 Ctrl-C 후 재기동 | 200 20건(결과 유실 0), 백엔드 실행 20회(재실행 0), 서버 종료 코드 0 |
| 워커 재시작 | 진행 중 1건에서 워커 강제 종료 후 재기동 | 진행 중 요청 200, 이후 10건 200. 백엔드 실행 수는 관측값으로 기록(최소 1회 계약) |
| 이벤트 서버 2대 | 두 서버 목록으로 재기동, 100건 동시, 한 대 정상 종료 후 50건 | 모두 200, 두 서버 모두 호출을 나름 |
| 측정 | 원본 bench 부하 형태 | 지연 p50/p99와 처리량, 원자료 JSON |

## 실행과 증거

1. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` → `tests/reports/unit/`.
2. `cargo build --release`, ruvent `cargo build --release -p ruvent-server`, 원본 `cargo build --release --locked --bin apibond`.
3. `target/release/apibond-harness accept ...` → `tests/reports/acceptance/<시각>.md|json`(실행한 바이너리 SHA-256 포함).
4. `target/release/apibond-harness bench ...` → `tests/reports/performance/<시각>-compare.md|json`.
