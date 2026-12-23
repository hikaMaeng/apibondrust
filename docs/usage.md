# 사용법

## 구성 요소

1. `ruvent-server` 하나 이상(ruvent 저장소). 예시: [deploy/ruvent-server.example.json](../deploy/ruvent-server.example.json).
   * `apibond` 자격으로 등록·착수·완료·삭제·구독을 허용한다(권한은 메서드 단위뿐, ruvent 계획 9.15). 채널과 타입은 설정에 없다: 채널은 요청마다 게이트웨이가 정하는 UUIDv7이고, 타입 번호는 `apibond-wire::names`가 정한다.
   * 이벤트 서버는 메모리만 쓴다(ruvent 0.3.0). 재시작하면 대기 중인 `CALL`과 `PART`가 사라지며, 그 요청은 `call_deadline_ms`(기본 10분)까지 답을 기다린다. 설정에 `journal`, `durability`, `storage`, `server_id`가 남아 있으면 서버가 시작을 거부한다.
2. `apibond-worker --config apibond.json` 하나(라우팅 권한, 계획 D3).
3. `apibond-gateway --config apibond.json` 하나 이상. 상태가 없으므로 앞단 고정이 필요 없다.

두 프로그램은 같은 설정 파일을 읽고 각자 필요한 절만 쓴다. `--check`는 설정과 필요한 환경 변수만 검증하고 끝낸다.

## 설정 (`apibond.example.json`)

아래 표는 `events` 설정이다.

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

크기 값은 1..15 MiB여야 한다(이벤트 하나의 본문 상한 16 MiB, B13). 게이트웨이는 순서가 바뀐 응답 조각을 요청마다 최대 64 MiB까지 보관한다. 빠진 조각이 확인되면 `answer_idle_ms`를 기다린다. 이 값이 비어 있으면 `call_deadline_ms`를 쓴다.

### 모델 라우팅

`models.<별칭>.backends[]`의 각 항목에 `"priority": 1`처럼 숫자를 지정한다. 부호 있는 64비트 정수 범위에서 작은 숫자가 먼저다. 동률이면 배열에서 앞에 등록한 노드를 고른다.

기본 설정에서는 처리 중인 요청과 업스트림 대기열이 모두 비어 있는 노드부터 고른다. 유휴 노드가 없으면 여유 슬롯이 있는 노드에 같은 우선순위를 적용한다.

`models.<별칭>.priority_first`를 `true`로 설정하면 우선순위가 높은 그룹의 슬롯을 먼저 채운다. 같은 그룹에서는 유휴 노드를 먼저 고른다. 조건이 같으면 등록 순서를 따른다. 예를 들어 슬롯이 두 개씩인 A, B, C의 우선순위가 각각 1, 2, 2라면 동시 요청 여섯 건을 A, A, B, C, B, C 순으로 배정한다. 두 방식 모두 이미 고정된 세션, 상태 소유자, 명시적으로 지정한 백엔드는 기존 경로를 따른다.

모델에 우선순위를 하나라도 지정하면 그 모델에서 생략한 값은 `0`으로 처리한다. 모두 생략한 모델은 기존 부하 분산을 사용한다. 운영 중에는 `/admin/reload`로 우선순위를 갱신한다.

`models.<별칭>.backends[].capabilities`에 백엔드별 지원 기능을 적는다. 값은 `tools`, `image_input`, `image_output`, `audio_input`, `audio_output`, `file_input`, `structured_output`이다. 생략하면 원래와 같이 모델과 API 계열로 배정한다. 빈 배열은 이 목록에 있는 기능을 모두 지원하지 않는다는 표시다.

`routing.default_models`에는 본문에 모델이 없는 요청에 쓸 별칭을 API 계열별로 정한다. 예를 들어 `{"openai":"bonded-model","responses":"bonded-model"}`로 설정한다. 요청에 모델이나 이미 관측한 리소스 ID가 없으면 기존 세션과 이 기본값을 순서대로 확인한다. 기본값도 없으면 해당 API를 쓰는 첫 별칭을 고른다.

### LM Studio 분류 모델로 자동 배정

LM Studio 0.4.26 Build 4부터 분류 모델을 `/v1/systemone` 또는 `/v1/decisions`에서 호출할 수 있다. Apibond는 `/v1/systemone`의 `noul` 점수를 사용한다. LM Studio에서 분류 모델을 로드하고 `GET /api/v1/models`의 `type: "decision"`과 `loaded_instances[].id`를 확인한다. 실행기와 GGUF 조합이 분류 모델을 지원해야 한다. [LM Studio 변경 이력](https://lmstudio.ai/changelog/lmstudio) · [System One API](https://lmstudio.ai/docs/developer/jev-compat/systemone) · [모델 조회](https://lmstudio.ai/docs/developer/rest/list)

기존 `routing`에 `auto`를 추가한다. `chat-standard`와 `chat-fast`는 `models`에 등록한 서로 다른 OpenAI 생성 모델 별칭으로 바꾼다. `base_url`에는 LM Studio의 HTTP 주소와 포트만 적는다. API 토큰을 쓰는 서버라면 `token_env`에 토큰을 읽을 환경 변수 이름을 지정한다.

```json
{
  "auto": {
    "mode": "shadow",
    "baseline_model": "chat-standard",
    "economy_model": "chat-fast",
    "economy_threshold_bps": 9500,
    "lm_studio": {
      "base_url": "http://127.0.0.1:1234",
      "model": "apibond-decision",
      "token_env": null,
      "timeout_ms": 500,
      "max_in_flight": 4,
      "max_input_bytes": 8192
    }
  }
}
```

게이트웨이와 워커에 같은 설정을 넣고 두 프로세스를 시작한다. `routing.auto` 변경은 재시작으로 적용하며 워커의 세션 배정은 재시작 때 초기화된다. `POST /v1/chat/completions`의 JSON에 `"model": "auto"`를 주면 분류한다. 텍스트와 스트리밍을 지원한다. 도구, 이미지, 저장된 상태와 전용 옵션에는 일반 모델 별칭을 지정한다. 분류 서버에는 대화 메시지와 요청한 출력 토큰 상한이 전달된다.

| 모드 | 새 세션에 답하는 모델 |
| --- | --- |
| `shadow` | LM Studio 점수를 기록하고 기준 모델을 사용 |
| `enforce` | 점수가 임계값 이상이면 저비용 모델, 그 외에는 기준 모델 |
| `off` | 분류 호출을 생략하고 기준 모델을 사용 |

`9500`은 모델 점수 `0.95`를 뜻하는 설정 예시다. 운영값은 두 생성 모델의 실제 응답을 비교한 결과로 정한다. 분류기가 실패하거나 제한 시간을 넘기면 새 세션은 기준 모델을 선택한다. 같은 세션으로 재요청하면 처음 예약한 모델 별칭을 계속 쓴다. 분류 점수와 실제 선택은 게이트웨이·워커 디버그 로그에서 확인한다. [분류 모델 평가 방법](model-routing-classifiers.md)

### 분류 API 직접 호출

Apibond의 `POST /v1/systemone`과 `POST /v1/decisions`는 최상위 `decisions` 설정으로 연다. 값은 위 `lm_studio` 객체와 같은 형식이다. 요청의 `model`은 `decisions.model`과 같아야 한다. `routing.auto`에서도 같은 서버를 쓸 때는 `routing.auto.lm_studio`를 생략한다. `routing.auto` 없이 `decisions`를 설정해도 두 경로를 호출할 수 있다.

```json
{
  "model": "vllm-d3-lite",
  "state": "배송 예정일을 알려 주세요.",
  "questions": {
    "shipping": { "type": "noul", "instructions": "배송에 관한 문의인가?" }
  }
}
```

이 JSON을 Apibond의 `/v1/systemone`에 보낸다. `/v1/decisions`는 OpenAI Decisions 형식의 JSON을 받는다. 인바운드 인증은 Apibond 설정을 따르고 업스트림에는 `decisions.token_env`의 토큰을 보낸다. 게이트웨이가 LM Studio의 응답 상태와 본문을 돌려준다. 요청 상한은 `max_input_bytes`, 응답 상한은 1 MiB다. 직접 호출과 `auto`가 동일한 설정을 쓰면 `max_in_flight`를 함께 사용한다. `decisions` 변경은 재시작으로 적용한다. [System One 형식](https://lmstudio.ai/docs/developer/jev-compat/systemone) · [OpenAI Decisions 형식](https://lmstudio.ai/docs/developer/openai-compat/decisions)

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

## 음성 합성과 전사

[Voice 백엔드 설정](../deploy/voice.example.json)의 `backends`, `models`, `routing.default_models` 항목을 Apibond 설정의 같은 위치에 추가한다. Voice 서버는 `127.0.0.1:8765`, Apibond 호출 주소는 `http://127.0.0.1:18180/v1`이다. 게이트웨이와 워커에 같은 설정을 적용한다. Voice 서버에 Bearer 키를 설정했다면 각 백엔드의 `auth`에 `scheme: bearer`와 키를 읽을 환경 변수 이름 `env`를 지정한다.

예제의 `voice-tts.capacity`는 동시 합성 요청 24건을 Voice로 전달한다. Voice는 호환되는 Qwen 요청의 문장을 묶어서 합성한다. 배치 크기는 문장 길이에 따라 달라진다. 실행 중에는 관리 API로 용량을 갱신한 뒤 `GET /status`에서 `voice-tts`의 `capacity`와 전체 `config.call_slots`를 확인한다.

다른 장비에서는 Apibond 게이트웨이의 IP 주소나 호스트 이름으로 `:18180/v1`에 접속한다. 음성 API에도 Apibond의 공통 인바운드 인증 설정을 적용한다.

| 요청 | 전달하는 입력과 응답 |
| --- | --- |
| `GET /v1/models` | `apibond.apis`에서 `speech` 또는 `transcriptions`를 골라 호출할 모델 ID 조회 |
| `GET /v1/audio/voices` · `GET /v1/audio/voices/{id}` | 기본 합성 백엔드의 등록 목소리 목록과 상세 정보 |
| `POST /v1/audio/speech` | JSON `model`, `input`, `voice` 등. 바이너리 또는 SSE 스트림과 `X-Speech-Id` |
| `GET /v1/audio/speech/{id}` · `POST /v1/audio/speech/{id}/cancel` | `X-Speech-Id`를 발급한 백엔드의 상태 조회와 취소 |
| `POST /v1/audio/transcriptions` | Multipart `model`, `file`, 선택 필드 `language`, `response_format`. Voice 서버가 렌더링한 전사 결과 |

합성할 때는 목록에서 고른 목소리 ID를 `voice`에 넣는다. `tts-1`은 `qwen3-tts-1.7b-base`, `whisper-1`은 `fw-large-v3`를 호출한다. 다른 엔진을 고르려면 `model`에 목록의 실제 ID를 넣는다. `alloy` 같은 OpenAI 음성 이름은 Voice에 설정한 기본 목소리로 매핑된다. 새 목소리 등록은 Voice 서비스에서 진행한다. 전사는 파일 크기 25 MB까지 받으며 `json`, `text`, `srt`, `vtt` 형식을 제공한다.

## 종료

* 게이트웨이: Ctrl-C → 진행 중 응답을 `shutdown_timeout_secs`까지 마친다.
* 워커: Ctrl-C → 모든 창 0, 진행 중 호출을 유예 안에 마치고 남은 것은 `Release{failed: false}`.
* 이벤트 서버: Ctrl-C → 계획 2.8 순서. 착수 상태는 재기동을 넘고 워커가 같은 표지로 완료한다.
