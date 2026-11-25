# 사용법

## 구성 요소

1. `ruvent-server` 하나 이상(ruvent 저장소). 예시: [deploy/ruvent-server.example.json](../deploy/ruvent-server.example.json).
   * 자격 하나(`apibond`)가 `apibond.*`, `reply.*`에 등록·착수·완료·구독 권한을 가진다.
   * 저널이 있어야 `apibond.call`과 `apibond.part`가 재시작을 넘는다. `apibond.cancel`은 휘발로 둔다.
2. `apibond-worker --config apibond.json` 하나(라우팅 권한, 계획 D3).
3. `apibond-gateway --config apibond.json` 하나 이상. 상태가 없으므로 앞단 고정이 필요 없다.

두 프로그램은 같은 설정 파일을 읽고 각자 필요한 절만 쓴다. `--check`는 설정과 필요한 환경 변수만 검증하고 끝낸다.

## 설정 (`apibond.example.json`)

원본 apibond의 키(`listen`, `inbound_auth`, `runtime`, `routing`, `limits`, `transport`, `backends`, `models`)는 뜻이 같다. 새 절은 `events`다.

| 키 | 기본값 | 쓰는 쪽 | 뜻 |
| --- | --- | --- | --- |
| `servers` | `["127.0.0.1:7400"]` | 둘 다 | 모든 이벤트 서버(`host:port`) |
| `token_env` | 없음(빈 토큰) | 둘 다 | 이벤트 서버 서비스 토큰을 담은 환경 변수 이름 |
| `call_deadline_ms` | 3600000 | 둘 다 | 게이트웨이가 답을 기다리는 시간, 호출 이벤트의 `expires`, 워커의 용량·조각 대기 한도 |
| `inline_body_bytes` | 8 MiB | 게이트웨이 | 이보다 큰 본문은 조각 시리즈 |
| `part_bytes` | 4 MiB | 게이트웨이 | 조각 하나의 크기 |
| `fragments` | 4096 | 게이트웨이 | 요청마다 쌓아 두는 조각 수. 넘으면 유실 표시 → 응답을 끊는다 |
| `inline_response_bytes` | 1 MiB | 워커 | 길이를 아는 비스트리밍 응답이 이 이하면 결과 이벤트 하나 |
| `fragment_bytes` | 1 MiB | 워커 | 조각 하나의 최대 본문 |
| `parts_dir` | `work/parts` | 워커 | 조각 저장소(로컬 디스크) |
| `series_keep_secs` | 600 | 워커 | 이만큼 손대지 않은 시리즈는 새 시리즈가 올 때 지운다 |
| `slots` | 백엔드 용량 합 | 워커 | 호출 창 |
| `part_slots` | 16 | 워커 | 조각 창 |
| `result_keep_ms` | 60000 | 워커 | 결과가 게이트웨이를 기다리는 시간(B10) |

크기 값은 1..15 MiB여야 한다(이벤트 하나의 본문 상한 16 MiB, B13).

## HTTP

경로·헤더·오류 봉투는 원본 [api.md](../../apibond/docs/api.md)와 같다. 더해진 것:

* 응답 헤더 `x-apibond-session-id`: 요청에 세션이 없어 게이트웨이가 발급했을 때. 다음 요청에 그대로 보내면 같은 백엔드로 간다.
* `GET /status`: 워커의 라우팅 상태 + `events.calls_per_server`.
* `GET /healthz`: `event_servers_joined`(응답 채널 참여가 확인된 이벤트 서버 수).

## 종료

* 게이트웨이: Ctrl-C → 진행 중 응답을 `shutdown_timeout_secs`까지 마친다.
* 워커: Ctrl-C → 모든 창 0, 진행 중 호출을 유예 안에 마치고 남은 것은 `Release{failed: false}`.
* 이벤트 서버: Ctrl-C → 계획 2.8 순서. 착수 상태는 재기동을 넘고 워커가 같은 표지로 완료한다.
