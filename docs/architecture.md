# 구조

## 크레이트

| 크레이트 | 종류 | 내용 | 원본에서 옮긴 것 |
| --- | --- | --- | --- |
| `apibond-wire` | 순수 | 이벤트 이름, payload 틀(JSON 머리 + 헤더 블록 + 원 바이트 본문), `CallHead`, `Fragment`, `Outcome`, `PartHead` | 없음 |
| `apibond-config` | 순수(파일 읽기만) | 설정 스키마·기본값·검증. 비밀은 `Env`로 읽는다 | `config.rs` |
| `apibond-native` | 순수 | 요청 JSON 검사, 모델 치환(메모리·조각 계획), 응답 id 관측기, 헤더 거르기 | `inspect.rs`, `proxy.rs`의 `clean_headers` |
| `apibond-gateway` | 라이브러리 + 바이너리 | HTTP 표면 전체 | `proxy.rs`의 수신 쪽, `routing.rs`의 `authenticate`·`models` |
| `apibond-worker` | 라이브러리 + 바이너리 | 라우팅, 중계, 조각 저장소, 취소, 탐침 | `routing.rs`, `proxy.rs`의 상위 호출 |
| `apibond-testkit` | 시험 전용 | 가짜 추론 서버, 프로세스 안 스택, 원본 계약 시험 | `tests/*.rs` |
| `apibond-harness` | 도구 | 실제 프로세스 인수, 원본 대비 측정 | `examples/bench.rs` |

wire·config·native는 게이트웨이와 워커가 함께 쓰고 바뀌는 이유가 다르다(전송 형식, 설정 스키마, 네이티브 API 지식). 게이트웨이와 워커는 각자 바이너리다.

## 폴더 (변경 속도 단위)

```text
crates/apibond-gateway/src/  auth/ endpoint/ session/ accept/ dispatch/ answer/ errors/ models/
crates/apibond-worker/src/   routing/(backend.rs, select.rs, tests.rs) relay/(body.rs, response.rs, collection.rs) parts/ cancel/ maintenance/ service/
crates/apibond-wire/src/     names/ api/ frame/ call/ fragment/ outcome/ part/
crates/apibond-native/src/   inspect/ rewrite/ probe/ headers/ multipart.rs
crates/apibond-testkit/      src/(mock/ embed/ bench/ serve/ stack/)  tests/(native sessions streaming state failures auth maintenance embeddings json_body_idle multi_server)
crates/apibond-harness/src/  procs/ configs/ accept/ bench/
```

## 이벤트

채널에는 이름이 없다(ruvent v4.9). 게이트웨이는 요청마다 UUIDv7 채널을 만든다. 이벤트 서버는 착수용 이벤트를
타입으로 워커에게 배정하고(워커는 `Service::typed()`로 타입만 참여한다), 발송은 채널로 나눈다. 타입 번호는
`apibond-wire::names`가 정한다(1–99 착수용, 100–199 발송).

| 타입 | 채널 | 종류 | 보내는 쪽 → 받는 쪽 | payload |
| --- | --- | --- | --- | --- |
| `CALL` = 1 | 요청 채널 | 착수용(영속) | 게이트웨이(생산자) → 워커(타입 참여, 창 = 용량 합) | `CallHead` + 정리된 요청 헤더 + 본문(또는 시리즈 참조) |
| `STATUS` = 2 | `/status` 묻기 하나의 채널 | 착수용 | 게이트웨이 → 워커(타입 참여, 창 2) | 없음 |
| `PART` = 3 | 시리즈 채널(시리즈 id = 그 채널의 글) | 착수용(영속) | 게이트웨이(생산자) → 워커(타입 참여, 창 16) | `PartHead{series, index, count, total}` + 조각 바이트 |
| `CANCEL` = 100 | 요청 채널 | 발송 | 게이트웨이 → 그 호출을 돌리는 워커(호출 동안 그 채널을 구독) | 없음 |
| `FRAGMENT` = 101 | 요청 채널 | 발송 | 워커 작업 연결(실행 중 방출) → 그 요청의 게이트웨이 구성원 | `Fragment::Head{seq 0}` / `Fragment::Body{seq}` |
| `OUTCOME` = 102 | 요청 채널 | 발송 | 워커 완료의 발송 후속(한 스텝) → 그 요청의 게이트웨이 구성원 | `Outcome::{Complete, End{n}, Abort, Fail, Status}` |

```text
게이트웨이                       이벤트 서버                           워커
 [parts → 시리즈 채널, PART] ──►  (조각마다 착수용) ───타입 참여·창──►  parts/: <series>/<i>.part, 마지막이 complete 배타 생성
 open(요청 채널 C) = 구성원 구독
 producer.send(C, CALL) ───────►  (C, CALL) ─────타입 참여·창(용량 합)►  relay: C 구독(취소용) → 소유·세션·부하 → select_wait → 본문 → 상위
                       ◄─────── FRAGMENT(발송, C) ◄────────────────  head(0), body(1..)
                       ◄─────── OUTCOME(발송, C, 완료와 한 스텝) ◄─────  End{n} | Complete | Fail | Abort
 응답 드롭 ────────────► CANCEL(발송, C) + 대기 중이면 CALL 삭제 ───►  cancel/: 중계 중단, 용량 반납
```

* 작은 비스트리밍 응답(길이를 알고 1 MiB 이하)은 결과 이벤트 하나로 온다. 나머지는 조각으로 온다. 이미 도착한 상위 조각은 합쳐 보내되 채우려고 기다리지 않는다.
* 워커는 실행 ID와 조각 번호를 응답에 붙인다. 게이트웨이는 번호가 이어지는 구간만 HTTP에 쓴다. 순번이 앞선 조각이 늦으면 버퍼에서 기다린다. 종료 이벤트가 먼저 와도 종료 이벤트에 적힌 조각 수가 찰 때까지 응답을 끝내지 않는다. 서로 다른 실행의 조각이 섞이거나 빈틈이 기한 안에 메워지지 않으면 오류를 반환한다.
* 요청 본문 시리즈도 도착 순서와 무관하다. 워커가 조각을 인덱스로 저장한다. `CALL`은 시리즈가 완성된 뒤 상위 요청을 보낸다. ruvent는 이벤트 등록·착수·완료와 구독자 전달을 맡는다.
* 결과도 발송이다. 그 순간 게이트웨이가 그 채널을 구독하고 있지 않으면(이벤트 서버 재시작 직후 등) 결과는 사라진다. 게이트웨이는 자기 한도(호출 기한 504, 유휴 한도)로 끝낸다. 결과를 지킬지는 워커의 일이다(ruvent 계획 v4.8).
* 이벤트 서버는 재시작하면 대기·착수 장부를 모두 잊는다(ruvent 0.3.0, 저널 없음). 게이트웨이는 요청을 다시 등록하지 않는다. 추론이 두 번 실행될 수 있기 때문이다. 재시작을 걸친 요청은 호출 기한 504나 클라이언트의 시간 제한으로 끝난다. 계획한 교체는 `apibond-live.py`가 요청이 빠진 뒤에 내리므로 여기에 걸리지 않는다.
* 취소. 클라이언트가 떠나면 게이트웨이는 요청 채널에 `CANCEL`을 발송한다. 호출이 아직 대기 중이면 그 호출을 삭제한다(삭제된 호출은 돌지 않는다). 워커는 돌리는 호출의 채널을 호출 동안 구독해 `CANCEL`을 받는다. 그 구독은 워커 자신의 조각·결과도 돌려받는다(버린다). 배정 뒤 구독이 서기 전(한 왕복)에 온 취소는 보이지 않아 그 중계는 끝까지 돈다.
* 워커가 처리한 오류는 `OUTCOME`으로 전달한다. 착수 기한이 지나거나 워커가 끊겨 같은 호출이 다시 배정될 수 있다. 게이트웨이는 실행 ID가 다른 응답의 바이트를 합치지 않는다.

## 상태 선언

| 상태 | 키 | 범위 | 수명 | 상한 | 정리 주체 |
| --- | --- | --- | --- | --- | --- |
| 세션 표 | (범위, 세션 id) → 백엔드, 마지막 사용, 진행 수 | 워커, 모델 풀마다 | 첫 호출 ~ 마지막 호출 끝 + TTL, 또는 LRU | `max_sessions_per_model` | `select`(지연 TTL), LRU, 탐침 루프의 `sweep` |
| 상태 소유 | (범위, 제공자, id) → 모델, 백엔드 | 워커 | 관측 ~ `state_ttl_secs` 유휴 | `max_state_entries` | `owner`(지연 TTL), LRU |
| 예약 용량 | 백엔드 → 진행 수 | 워커 | 선택 ~ 중계 끝 | 백엔드 `capacity` | `BackendGuard` 드롭(반납 통지) |
| 진행 중 중계 | 응답 채널 이름 → 깨우기 | 워커 | 중계 시작 ~ 끝 | 호출 슬롯 | `Registration` 드롭 |
| 이른 취소 | 응답 채널 이름 | 워커 | 취소 관측 ~ 그 호출 시작, 또는 LRU | 4096 | 호출 시작, LRU |
| 조각 저장소 | 시리즈 id 디렉터리 | `parts_dir` | 첫 조각 ~ 호출 소비, 또는 `series_keep_secs` 유휴 | 진행 중 시리즈 | 호출(`remove`), 새 시리즈가 올 때의 청소 |
| 조각 대기자 | 시리즈 id → 깨우기 | 워커 | 호출 대기 ~ 시리즈 제거 | 호출 슬롯 | `remove` |
| 서버별 호출 수 | 이벤트 서버 주소 | 워커 | 기동 ~ 종료 | 서버 수 | 없음(계수기) |
| 요청 허가 | 없음 | 게이트웨이 | 요청 ~ 응답 끝 | `max_open_requests` | 세마포어 |
| JSON 예산 | 바이트 | 게이트웨이 | 수신 ~ 호출 이벤트 등록 | `buffered_json_budget_bytes` | 세마포어 |
| 응답 구성원 | 요청 하나 = 응답 채널 하나(`Answer`) | 게이트웨이(팬아웃) | 등록 전 구독 ~ 결과·한도·클라이언트 이탈 | 진행 중 요청(`max_open_requests`) | `Answer` 드롭(구독 해지) |
| 응답 재조립 버퍼 | 순번과 조각 바이트 | 게이트웨이, 요청마다 | 늦은 조각 대기 ~ HTTP 쓰기 | `fragment_backlog` 이내, 최대 64 MiB | 응답 종료 |
| 구성원 버퍼 | 응답 하나 | 게이트웨이(팬아웃 허브) | 답의 시작 ~ 본문 끝 | `fragment_backlog` 이벤트, 넘으면 허브가 떼어 냄 | 구성원 드롭 |

## 타이머

* 워커는 `health_interval_ms`마다 백엔드 헬스 및 큐 상태를 확인한다. 용량 대기와 조각 대기는 통지로 깨어난다. 헤더·본문·호출 기한은 워커 설정을 따른다.
* 게이트웨이 타이머는 JSON 입력 유휴 시간과 응답 대기 시간(`call_deadline_ms`, `answer_idle_ms`)을 잰다. MCP 프로필은 파일 변경 알림으로 갱신하며, 알림 누락에 대비해 30초마다 다시 확인한다.
