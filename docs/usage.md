# 사용법

## 구성 요소

1. `ruvent-server` 하나 이상(ruvent 저장소). 예시: [deploy/ruvent-server.example.json](../deploy/ruvent-server.example.json).
   * 자격 하나(`apibond`)가 등록·착수·완료·삭제·구독 권한을 가진다(권한은 메서드 단위뿐, ruvent 계획 9.15). 채널과 타입은 설정에 없다: 채널은 요청마다 게이트웨이가 정하는 UUIDv7이고, 타입 번호는 `apibond-wire::names`가 정한다.
   * 저널이 있어야 `CALL`과 `PART`가 재시작을 넘는다. 발송(`CANCEL`, `FRAGMENT`, `OUTCOME`)은 저널에 쓰이지 않는다.
2. `apibond-worker --config apibond.json` 하나(라우팅 권한, 계획 D3).
3. `apibond-gateway --config apibond.json` 하나 이상. 상태가 없으므로 앞단 고정이 필요 없다.

두 프로그램은 같은 설정 파일을 읽고 각자 필요한 절만 쓴다. `--check`는 설정과 필요한 환경 변수만 검증하고 끝낸다.

## 설정 (`apibond.example.json`)

원본 apibond의 키(`listen`, `inbound_auth`, `runtime`, `routing`, `limits`, `transport`, `backends`, `models`)는 뜻이 같다. 새 절은 `events`다.

| 키 | 기본값 | 쓰는 쪽 | 뜻 |
| --- | --- | --- | --- |
| `servers` | `["127.0.0.1:7400"]` | 둘 다 | 모든 이벤트 서버(`host:port`) |
| `token_env` | 없음(빈 토큰) | 둘 다 | 이벤트 서버 서비스 토큰을 담은 환경 변수 이름 |
| `call_deadline_ms` | 600000 | 둘 다 | 답이 시작될 때까지의 한도: 이벤트 서버 대기열, 워커의 용량·조각 대기. 넘으면 게이트웨이가 504로 답하고 대기 중인 호출을 삭제한다(이벤트 서버에는 만료가 없다) |
| `answer_idle_ms` | `null` | 게이트웨이 | 답이 시작된 뒤 두 조각 사이의 최대 간격. 넘으면 본문을 오류로 끊고 취소한다. `null`이면 한도 없음(기본값, 원본처럼 추론 대기에 기한을 두지 않는다). 전체 길이에는 한도가 없다. 값을 두면 응답 머리를 먼저 보내고 본문을 몇 분 뒤에 보내는 상위 서버(비스트리밍 추론, 긴 OCR)의 답이 그 간격에서 끊긴다. 2026-11-28까지 기본값 300000에서 PDFit OCR 요청이 300초에 끊겼다 |
| `run_limit_ms` | 3600000 | 워커 | 호출 하나의 실행 한도(스트리밍 포함) |
| `inline_body_bytes` | 8 MiB | 게이트웨이 | 이보다 큰 본문은 조각 시리즈 |
| `part_bytes` | 4 MiB | 게이트웨이 | 조각 하나의 크기 |
| `fragment_backlog` | 4096 | 게이트웨이 | 클라이언트가 아직 가져가지 않은 조각 수의 한도. 넘으면(느린 클라이언트) 본문을 오류로 끊고 취소한다. 이벤트 쪽은 기다리지 않는다 |
| `inline_response_bytes` | 1 MiB | 워커 | 길이를 아는 비스트리밍 응답이 이 이하면 결과 이벤트 하나 |
| `fragment_bytes` | 1 MiB | 워커 | 조각 하나의 최대 본문 |
| `parts_dir` | `work/parts` | 워커 | 조각 저장소(로컬 디스크) |
| `series_keep_secs` | 600 | 워커 | 이만큼 손대지 않은 시리즈는 새 시리즈가 올 때 지운다 |
| `slots` | 백엔드 용량 합 | 워커 | 호출 창 |
| `part_slots` | 16 | 워커 | 조각 창 |
| `max_failures` | 5 | 워커 | 이벤트의 실패 횟수(lease 만료, 패닉으로 끊긴 실행)가 이만큼이면 다시 돌리지 않고 502 결과로 완료한다. 이벤트 서버는 실패를 세기만 한다(ruvent 계획 9.15) |

크기 값은 1..15 MiB여야 한다(이벤트 하나의 본문 상한 16 MiB, B13).

### 모델 라우팅

`models.<별칭>.backends[].capabilities`에 백엔드별 지원 기능을 적는다. 값은 `tools`, `image_input`, `image_output`, `audio_input`, `audio_output`, `file_input`, `structured_output`이다. 생략하면 원래와 같이 모델과 API 계열로 배정한다. 빈 배열은 이 목록에 있는 기능을 모두 지원하지 않는다는 표시다.

`routing.default_models`에는 본문에 모델이 없는 요청에 쓸 별칭을 API 계열별로 정한다. 예를 들어 `{"openai":"bonded-model","responses":"bonded-model"}`로 설정한다. 요청에 모델이나 이미 관측한 리소스 ID가 없으면 기존 세션과 이 기본값을 순서대로 확인한다. 기본값도 없으면 해당 API를 쓰는 첫 별칭을 고른다.

### 실행 중 라우팅 설정 다시 읽기

Apibond 로컬 운영 HTTP 포트는 `18180`이다. 추론과 관리 API를 같은 게이트웨이에서 받으며, 관리 API는 게이트웨이 호스트의 루프백 접속만 허용한다. 워커 한 대 구성에서 게이트웨이와 워커를 시작할 때 같은 `APIBOND_ADMIN_TOKEN`과 같은 JSON을 지정한다. JSON을 저장한 뒤 호출한다.

```powershell
curl.exe --fail-with-body -X POST -H "Authorization: Bearer $env:APIBOND_ADMIN_TOKEN" http://127.0.0.1:18180/admin/reload
```

`200` 응답은 적용한 파일의 `sha256`, 변경된 백엔드와 모델, 고정된 `call_slots`를 담는다. 같은 설정을 다시 읽으면 `changed: false`를 돌려준다. JSON 또는 설정 검증 오류는 `422`, 재시작이 필요한 변경은 `409 restart_required`로 답한다. 게이트웨이의 `GET /status`에서 적용 해시(`config.sha256`)와 백엔드 가용 상태를 확인한다. 되돌릴 때는 이전 JSON을 복원하고 같은 API를 호출한다.

리로드 범위는 `backends`, 기존 공개 모델의 백엔드 매핑, `routing.default_models`다. 공개 모델 목록에 표시되는 별칭, API 계열, raw 설정을 바꾸려면 재시작이 필요하다. 백엔드별 용량은 바뀌지만 Ruvent 호출 슬롯은 시작 시 값으로 유지된다. `health_path`를 둔 신규 노드는 상태 확인을 통과한 뒤 배정에 참여한다. 이미 배정된 요청은 기존 백엔드에서 마친다.

### 백엔드 헬스 관리

워커는 `transport.health_interval_ms` 간격으로 백엔드를 확인한다. `health_path`를 설정하면 지정한 경로에 GET을 보내고 응답 상태만 확인한다. 값이 비어 있으면 `/v1/models`에 본문 없는 HEAD를 보낸다. HEAD는 서버 도달 여부만 확인하므로 모델 로딩까지 확인할 백엔드에는 `health_path`를 지정한다.

추론 중 `500`·`502`·`503`·`504`나 연결·응답 수신 오류를 관측하면 새 배정에서 그 백엔드를 제외한다. 원래 요청은 오류를 받는다. `cooldown_ms`가 지난 뒤 프로브가 성공하면 추론 한 건을 허용한다. 그 요청이 `2xx`로 끝나면 정상 용량을 복구한다.

### 모델별 MCP 도구

`apibond.json`과 같은 디렉터리에 공개 모델 ID로 파일을 둔다. 예를 들어 모델 `qwen36-35b`의 파일은 `qwen36-35b.json`이다. 파일명에 쓸 수 없는 ID나 기본 설정 파일과 이름이 겹치는 ID에는 `%` 뒤에 모델 ID의 UTF-8 SHA-256을 16진수 소문자로 붙인 `.json` 이름을 쓴다.

```json
{
  "mcpServers": {
    "project": { "command": "my-mcp-server", "args": ["--stdio"] },
    "catalog": { "url": "http://127.0.0.1:9000/mcp" }
  }
}
```

`command`에는 실행 파일, `args`에는 인자, `env`에는 자식 프로세스용 환경 변수를 적는다. `cwd`의 기본값은 설정 디렉터리다. `url`은 Streamable HTTP 주소이며 `headers`로 인증 헤더를 지정한다. `"disabled": true`인 서버는 연결하지 않는다.

게이트웨이는 파일 생성·수정·삭제를 감시하고 메모리의 프로필을 갱신한다. 요청 처리 중 파일을 읽지 않는다. 프로필이 있는 모델의 Chat Completions·Responses·Messages 요청에 도구를 추가한다. 모델이 MCP 도구를 선택하면 Apibond가 호출하고 결과를 돌려준다. 스트리밍 요청은 도구 호출 여부를 판단할 때까지 각 추론 라운드를 버퍼링하고 마지막 라운드의 SSE를 보낸다. 모델이 클라이언트 도구와 MCP 도구를 한 라운드에서 함께 선택하면 `409`를 반환한다.

## HTTP

OpenAI Chat·Responses·Embeddings·Files·Uploads·Audio·Images, Anthropic Messages·Files·Batches의 HTTP 경로를 중계한다. 각 백엔드는 멀티모달 처리와 해당 API의 내장 도구를 맡는다. 워커는 관측한 응답 ID, Chat 오디오 ID, 파일 ID, Claude 컨테이너 ID를 발급 백엔드에 연결한다. 워커 밖에서 만든 ID를 여러 백엔드 중 하나로 보내려면 기존 세션이나 `x-apibond-backend`를 쓴다.

저장된 Chat·Files·Batches 목록은 여러 백엔드에서 읽어 합친다. `x-apibond-backend`를 붙인 목록은 지정한 백엔드의 응답이다. 다중 인바운드 키로 목록을 합칠 때는 요청 키로 소유권을 관측한 항목만 포함한다.

* 응답 헤더 `x-apibond-session-id`: 요청에 세션이 없어 게이트웨이가 발급했을 때. 다음 요청에 그대로 보내면 같은 백엔드로 간다.
* `GET /status`: 워커의 라우팅 상태 + `events.calls_per_server`.
* `GET /healthz`: `event_servers_observed`(관찰 연결이 살아 있는 이벤트 서버 수. 요청별 응답 채널은 이 연결로 구독한다).

## 종료

* 게이트웨이: Ctrl-C → 진행 중 응답을 `shutdown_timeout_secs`까지 마친다.
* 워커: Ctrl-C → 모든 창 0, 진행 중 호출을 유예 안에 마치고 남은 것은 `Release{failed: false}`.
* 이벤트 서버: Ctrl-C → 계획 2.8 순서. 착수 상태는 재기동을 넘고 워커가 같은 표지로 완료한다.
