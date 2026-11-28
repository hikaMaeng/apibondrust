# 실서버 확인 20261128_113627

apibondrust를 원본 apibond의 `apibond.json`과 같은 설정으로 0.0.0.0:18180에 띄우고, 실제 상위 서버로 호출했다.

* 실행: `ruvent-server`(127.0.0.1:7400, 저널 `durability: scheduled`) + `apibond-worker` + `apibond-gateway`, 세 프로세스
* 설정: 원본 `F:/dev/apibond/apibond.json`을 바탕으로 만든 `work/live/apibond.json`(저장소에 넣지 않음, 내용은 `live.json`의 `config`)
* 모델 연결: `qwen36-35b` → `qwen-dell`:`qwen36-35b:dell`, `qwen-tuf`:`qwen36-35b:tuf`; `embeddinggemma2:mp` → `embedding-mp`:`embeddinggemma2:mp`
* 원본 설정과 다른 점: 백엔드 `qwen-28`(`qwen36-35b:28`)을 `qwen-dell`(`qwen36-35b:dell`)로 바꿈, `events` 절 추가(토큰은 환경 변수 `APIBOND_EVENTS_TOKEN`)
* 시험 스크립트: `tests/live/live_check.py` (표준 라이브러리만 사용, 채팅 `max_tokens` 64)
* 실행 파일 sha256: ruvent-server `4bbe6b97542a…`, apibond-gateway `c823a00ea869…`, apibond-worker `4770df163800…` (전체 값은 `live.json`)

결과: 18/18 통과.

| 확인 | 결과 | 세부 |
| --- | --- | --- |
| chat session 1 | 통과 | `{"status": 200, "backend": "qwen-dell", "upstream_model": "qwen36-35b:dell", "ms": 6123, "finish": "length", "error": null}` |
| chat session 2 | 통과 | `{"status": 200, "backend": "qwen-tuf", "upstream_model": "qwen36-35b:tuf", "ms": 2889, "finish": "length", "error": null}` |
| chat session 3 | 통과 | `{"status": 200, "backend": "qwen-dell", "upstream_model": "qwen36-35b:dell", "ms": 6599, "finish": "length", "error": null}` |
| chat session 4 | 통과 | `{"status": 200, "backend": "qwen-tuf", "upstream_model": "qwen36-35b:tuf", "ms": 2376, "finish": "length", "error": null}` |
| chat session 5 | 통과 | `{"status": 200, "backend": "qwen-dell", "upstream_model": "qwen36-35b:dell", "ms": 3226, "finish": "stop", "error": null}` |
| chat session 6 | 통과 | `{"status": 200, "backend": "qwen-tuf", "upstream_model": "qwen36-35b:tuf", "ms": 2512, "finish": "length", "error": null}` |
| chat session 7 | 통과 | `{"status": 200, "backend": "qwen-dell", "upstream_model": "qwen36-35b:dell", "ms": 4659, "finish": "length", "error": null}` |
| chat session 8 | 통과 | `{"status": 200, "backend": "qwen-tuf", "upstream_model": "qwen36-35b:tuf", "ms": 2425, "finish": "length", "error": null}` |
| chat uses both backends with the mapped models | 통과 | `{"backend_to_model": {"qwen-dell": ["qwen36-35b:dell"], "qwen-tuf": ["qwen36-35b:tuf"]}}` |
| session affinity | 통과 | `{"backends": ["qwen-dell", "qwen-dell", "qwen-dell"]}` |
| chat streaming | 통과 | `{"status": 200, "backend": "qwen-tuf", "events": 65, "first_event_ms": 618, "ms": 2492, "text_chars": 230}` |
| anthropic messages | 통과 | `{"status": 200, "backend": "qwen-dell", "upstream_model": "qwen36-35b:dell", "stop": "max_tokens", "ms": 5647, "error": null}` |
| anthropic messages streaming | 통과 | `{"status": 200, "backend": "qwen-tuf", "events": 7, "first_event_ms": 628, "ms": 919}` |
| responses | 통과 | `{"status": 200, "backend": "qwen-dell", "upstream_model": "qwen36-35b:dell", "resp_status": "completed", "ms": 6137, "error": null}` |
| embeddings single | 통과 | `{"status": 200, "backend": "embedding-mp", "upstream_model": "embeddinggemma2:mp", "vectors": 1, "dims": 768, "ms": 93, "error": null}` |
| embeddings batch of 3 | 통과 | `{"status": 200, "backend": "embedding-mp", "vectors": 3, "indexes": [0, 1, 2], "ms": 121}` |
| embeddings refuses a chat-only model | 통과 | `{"status": 503, "error": "{\"error\":{\"code\":503,\"message\":\"no eligible backend has free capacity\",\"type\":\"overloaded_error\"}}"}` |
| unknown model refused | 통과 | `{"status": 404, "error": "{\"error\":{\"code\":404,\"message\":\"unknown public model\",\"type\":\"not_found_error\"}}"}` |

## 관찰

* 채팅 8회는 세션마다 `qwen-dell`과 `qwen-tuf`에 번갈아 배정됐고, 상위 서버가 돌려준 `model`은 각각 `qwen36-35b:dell`, `qwen36-35b:tuf`였다.
* `finish`가 `length`인 것은 `max_tokens` 64에서 끊겼기 때문이다(시험 의도).
* 채팅 모델(`qwen36-35b`)로 임베딩을 부르면 503 "no eligible backend has free capacity"가 즉시 온다. 원본 apibond의 `src/routing.rs`도 같은 문구를 낸다. 용량 부족처럼 읽히는 문구라 4xx가 더 맞을 수 있지만, 이번에는 원본과 같다는 것까지만 확인했다.
* 세 로그(`work/live/*.log`)에는 오류가 없었다. 경고는 게이트웨이의 "inbound authentication is explicitly disabled" 한 줄이다(원본 설정이 `inbound_auth.mode: none`).
