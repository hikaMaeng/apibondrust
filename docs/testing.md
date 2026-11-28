# 시험

## 명령

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

실제 프로세스 인수와 측정(release 바이너리가 먼저 있어야 한다):

```sh
cargo build --release                                   # apibondrust
(cd ../ruvent  && cargo build --release -p ruvent-server)
(cd ../apibond && cargo build --release --locked --bin apibond)
target/release/apibond-harness accept --server ../ruvent/target/release/ruvent-server.exe --stamp <YYYYMMDD_HHMMSS>
target/release/apibond-harness bench  --server ../ruvent/target/release/ruvent-server.exe --original ../apibond/target/release/apibond.exe --stamp <YYYYMMDD_HHMMSS>
```

계획: [tests/plans/apibond-on-ruvent-20261125.md](../tests/plans/apibond-on-ruvent-20261125.md).

## 시험 지도

| 위치 | 무엇을 | 원본 대응 |
| --- | --- | --- |
| `apibond-wire` 단위 | 틀·호출·조각·결과·부분 왕복, 잘린 틀 거절 | — |
| `apibond-config` 단위 | 설정 실패, JSON 유휴 기본값, 답 유휴 한도 기본값 없음, 비밀 조회, 이벤트 크기 한도 | `configuration_failures_are_explicit`, `json_input_idle_configuration_defaults_null_and_zero`, `answer_idle_defaults_to_no_limit_and_zero_is_invalid` |
| `apibond-native` 단위 | 중복 키, 모델 치환(메모리·계획), 늦은 id, 헤더 거르기 | `inspect.rs` 단위 시험 |
| `apibond-worker` 단위 | 용량 공유와 LRU, 상태 LRU와 충돌, 정렬 안정, **가득 찬 백엔드 대기와 반납 통지**, 조각 저장소(순서 섞임·중복·동시 완성 1회·기한·청소), 시리즈 본문 치환, 취소 장부 | `shared_backend_capacity_and_map_lru`, `review_state_lru_...`, `review_sorting_...` |
| `apibond-gateway` 단위 | 경로표, 리소스 id, 세션 우선순위·발급 | `review_resource_paths_...`의 일부 |
| `apibond-testkit/tests/native.rs` | 네이티브 경로 바이트 보존, raw·오류·헤더, 늦은 id·압축 502, 도구 인자 불투명, 경로 정규화, **20 MiB 본문 조각 시리즈** | 같은 이름 |
| `…/sessions.rs` | 동시 첫 세션 원자성, 신규 세션 분배, Claude 에이전트 고정, **세션 id 발급** | 같은 이름 |
| `…/streaming.rs` | 스트리밍 용량 유지와 취소(503 대신 대기), 300 이벤트 순서, 끊김 취소 | `streaming_holds_capacity_and_cancels` |
| `…/state.rs` | Responses 수명, 상태 충돌 409, Files, **큰 업로드 조각**, 헤더 기한 없음·API 계열 충돌 | 같은 이름 |
| `…/failures.rs` | 502 재실행 없음, 헤더 기한 504, 본문 한도, 메모리 예산, 예산 반납 시점, 전역 503 | 같은 이름 |
| `…/auth.rs` | 인바운드 키, 범위별 소유, 백엔드 자격 교체 | `actual_binary_authentication_...`(프로세스 안, 환경 맵) |
| `…/maintenance.rs` | 건강 탐침과 재배정, 큐 표본 폐기 | 같은 이름(기대 둘을 바꿈, 시험 주석) |
| `…/embeddings.rs`, `…/json_body_idle.rs` | 원본 그대로 | 같은 이름 |
| `…/multi_server.rs` | 이벤트 엔진 2개에 호출 분산, 전량 응답 | — |
| `…/answer_limits.rs` | 게이트웨이가 재는 답의 한도: 조각 사이 유휴(전체 길이가 아님), 기본 설정에서는 머리 뒤 무응답 구간에서 끊지 않음(2026-11-28 PDFit 300초 끊김), 느린 클라이언트의 `fragment_backlog` 초과는 짧은 본문이 아니라 오류 | `the_answer_idle_limit_is_a_gap_not_a_total`, `a_quiet_answer_is_not_cut_by_default`, `a_client_that_falls_behind_the_backlog_is_cut_not_shortened` |
| `apibond-harness accept` | 실제 프로세스 셋 7 시나리오 | — |
| `apibond-harness bench` | 원본 대 apibondrust 전송 측정 | `examples/bench.rs` |

계약 시험은 엔진을 프로세스 안에 두고 SDK `Local` 연결기로 붙는다. 게이트웨이와 워커는 실제 프로그램과 같은 `start`로 만든다. 실제 TCP·실제 프로세스는 하네스가 맡는다.

## 원본과 기대가 바뀐 시험

| 시험 | 원본 기대 | 지금 기대 | 근거 |
| --- | --- | --- | --- |
| `streaming_holds_capacity_and_cancels` | 같은 세션 두 번째 요청 503 | 대기하다가 첫 클라이언트가 끊으면(취소) 같은 백엔드로 200 | 개념 §5: 용량이 차도 즉시 503을 내지 않는다 |
| `failed_reassignment_preserves_affinity_when_the_owner_recovers` | 주인 다운 + 다른 백엔드 가득 → 503 | 대기하다가 주인 건강 회복 통지로 주인에게 200 | 같다 |
| `successful_reassignment_updates_affinity_and_session_counts` | 세션 없는 요청은 표에 안 들어감, 최종 2 | 발급 세션이 표에 들어감, 최종 3, `fresh`는 커서로 server-b | 개념: 세션 id 발급 |
| `shared_backend_capacity_and_map_lru` | 503 | `Selected::Full` | 같은 이유 |

## 보고서

| 파일 | 내용 |
| --- | --- |
| [tests/reports/unit/](../tests/reports/unit/) | fmt·clippy·전체 시험 실행 기록. 최종: `20261128_141946` 70 통과·0 실패(`answer_idle_ms` 기본값 null, 시험 2개 추가). 그 전: `20261126_220119` 68 통과·0 실패(ruvent v5.1: 착수 = 이벤트 id + 워커 uuid, apibond 코드 변경 없음). 그 전: `20261126_203952` 68 통과·0 실패(ruvent v5). 그 직전 `20261126_203519`는 `answer_limits`의 `a_client_that_falls_behind_the_backlog_is_cut_not_shortened` 1건이 실패했다(응답 머리 전에 연결이 끊김, 조각 버퍼 2의 타이밍 경합으로 본다). 그 시험만 세 번 다시 돌려 모두 통과했다. 그 전: `20261126_200054` 68 통과(v4.9), `20261126_141011` 68 통과(v4.8) |
| [tests/reports/acceptance/](../tests/reports/acceptance/) | 실제 프로세스 인수. 최종: `20261126_223019` 7/7(ruvent v5.1). v5.1의 첫 두 실행 `20261126_220345`, `20261126_220715`는 2/7이었다. 정상 요청은 통과했지만 스트리밍이 약 2.5초 만에 빈 본문으로 끝났고(통과 때는 약 8초), 그 뒤 같은 스택의 요청이 모두 실패했다. 서버 2대 시나리오는 새 스택이라 통과했다. 같은 시각에 ruvent 변경을 stash한 fa50dc2(v5)로 다시 빌드해 돌린 `20261126_222418`은 7/7이었다. 변경을 되돌려 다시 빌드한 뒤의 실행은 다섯 번 모두 7/7이었다: `20261126_222924dbg2`(디버그 로그), `20261126_223019`, `20261126_223122`, `20261126_223154`, `20261126_223226`. 실패한 두 실행과 통과한 실행은 소스가 같고 바이너리 해시만 다르다. 같은 소스를 다시 빌드해도 해시가 바뀐다는 것을 확인했다(ruvent-server `e725e183…`에서 `103fe223…`로). 원인은 찾지 못했다. 간헐적인 결함이 남아 있을 수 있다. 그 전: `20261126_204140` 7/7(ruvent v5: 최소 서버). 이벤트 서버 정상 재시작의 관찰값은 결과 유실 20/20이다. 서버가 3178 ms에 다시 올라와 백엔드 지연 2500 ms보다 늦었고, 모든 실행이 서버가 내려가 있는 동안 끝났다. 같은 상황을 재현한 시험은 v4.9 커밋에서도 결과를 잃었다. 따라서 v5의 퇴행이 아니라 '결과는 발송이고, 재구독보다 먼저 끝난 결과는 잃는다'는 계약이 드러난 것이다. `20261126_200310`(v4.9) 실행은 2453 ms에 올라와 유실 0이었다. 그 전: `20261126_200310` 7/7(v4.9: 요청 = UUIDv7 채널, 워커는 타입 참여), `20261126_135521` 7/7(v4.8: 요청별 응답 채널, 재시작 판정은 재실행 0), `20261126_000713` 7/7(v4.7), `20261125_220238` 7/7(v4.6) |
| [tests/reports/performance/](../tests/reports/performance/) | 원본 대비 측정 |
| [tests/reports/live/](../tests/reports/live/) | 실서버 확인: 원본 설정으로 18180에 띄워 실제 상위 서버(qwen36-35b:dell · :tuf, embeddinggemma2:mp)를 호출. `tests/live/live_check.py`. 최종: `20261128_113627` 18/18 통과 |

인수 기록의 경과(지운 것 없음):

* `20261125_215532` 6/7: 이벤트 서버가 Ctrl-C에 종료하지 않았다. 원인은 하네스였다. Git Bash가 물려준 "Ctrl-C 무시" 속성이 자식까지 상속돼 `CTRL_C_EVENT`가 처리기에 닿지 않았다. 실행기(무시 해제 후 실행)로 고쳤다. 이 실행에서 재시작 시나리오의 "재시작"은 실제로 일어나지 않았으므로 증거로 쓰지 않는다.
* `20261125_215920`, `20261125_220106` 7/7: 워커 재시작의 진행 중 요청이 21~28초 뒤에 1회만 실행됐다. "워커 회수가 늦다"는 가설은 실행 시각 계측(`backend_execution_arrivals_ms` = [18490])으로 기각됐다. 요청 등록 자체가 늦었다: 직전 서버 정상 종료의 `Bye{draining}` 때문에 게이트웨이 생산자가 긴 백오프(상한 30초)로 재접속했다. 시나리오 순서를 바꾸고 이 지연을 별도 관측값으로 기록했다(`20261125_220238`: 8514 ms).
* `20261126_000713` 7/7: ruvent v4.7에서 `draining` 뒤의 긴 재접속 상한(30초)을 없앤 뒤. 재시작 직후 새 요청 1 ms(`new_request_after_restart.latency_ms`). 이벤트 서버 바이너리는 바뀌지 않았고(SHA-256 같음), 바뀐 것은 게이트웨이·워커에 링크된 SDK다.
* `20261126_135521` 7/7: ruvent v4.8(요청별 응답 채널, 엔벨롭에서 `reply`·`correlation` 제거, wire v3). 이벤트 서버 재시작 시나리오의 판정을 "결과 유실 0, 재실행 0"에서 "종료 코드 0, 재실행 0"으로 바꿨다. 결과 보존은 워커의 일이라는 사용자 결정 때문이고, 결과 수는 관찰값으로 남긴다. 관찰: 진행 중 20건 중 200 17건, 결과 유실 3건(v4.7: 0건), 재실행 0. 잃은 3건은 재시작 직후 워커가 게이트웨이의 재구독보다 먼저 결과를 낸 경우로 보이고, 게이트웨이 호출 기한(600초) 무렵까지 기다렸다(진행 중 요청이 모두 끝난 시각: 서버 기동 뒤 597,490 ms). 이벤트 서버 바이너리 SHA-256 `a76fcbbb…`(보고서 `binaries`).
