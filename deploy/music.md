# 로컬 음악 생성 API

Apibond는 이 PC에서 실행하는 [ACE Music](https://acemusic.ai) V1 Flash의 세션 API를 사용한다. 서버는 `127.0.0.1:23765`, Apibond는 `127.0.0.1:18180`에서 접속한다. 게이트웨이는 음악 요청의 TCP 연결 상대가 루프백일 때만 허용한다. 로컬 리버스 프록시로 이 경로를 외부에 공개하지 않는다.

## 설정

아래 항목을 기존 설정의 `backends`와 `models`에 각각 추가한다. 음악 서버에는 모델 하나가 올라가므로 Apibond에서 라우팅을 마친 뒤 요청에서 `model`을 뺀다.

```json
{
  "backends": {
    "ace-music-local": {
      "base_url": "http://127.0.0.1:23765/api",
      "apis": ["music"],
      "capacity": 4,
      "health_path": "/api/info"
    }
  },
  "models": {
    "ace-music-v1-flash": {
      "backends": [
        {"backend": "ace-music-local", "model": "ace-music-v1-flash", "capabilities": ["audio_output"]}
      ]
    }
  }
}
```

`capacity`는 동시 HTTP 요청 수를 제어한다. 실제 곡 생성 대기열은 음악 서버가 관리한다. 생성 전에 음악 서버의 `GET /api/info` 응답에서 `readiness`가 `ready`인지 확인한다.

## 호출

```http
POST /v1/music/generations HTTP/1.1
Host: 127.0.0.1:18180
Content-Type: application/json

{"model":"ace-music-v1-flash","prompt":"Gentle jazz piano with upright bass","duration":20,"abc":false}
```

요청 한 건으로 곡 하나를 만든다. `prompt`와 `caption` 중 하나를 지정한다. `prompt`는 서버에 `caption`으로 전달한다. `lyrics`, `seed`, `duration`, `max_duration` 등은 보낸 값만 전달한다. 응답에서 `id`를 읽고 아래 경로를 호출한다.

| 메서드 | 경로 | 결과 |
| --- | --- | --- |
| GET | `/v1/music/generations/{id}` | 세션과 생성 상태 |
| GET | `/v1/music/generations/{id}/events?since=0` | 마지막으로 읽은 seq 이후의 이벤트 |
| GET | `/v1/music/generations/{id}/stream?start=0&end=48000` | 준비된 첫 1초의 PCM |
| GET | `/v1/music/generations/{id}/content?format=flac` | FLAC(기본값), WAV 또는 MP3 |
| POST | `/v1/music/generations/{id}/cancel` | 생성 중단, 생성한 구간은 서버가 보관 |

`audio` 이벤트의 `end`까지 한 번에 최대 32초씩 요청한다. PCM은 48 kHz 스테레오이며 좌우 샘플을 번갈아 담은 little-endian float32 형식이다. 곡 상태가 `complete`이면 완성 파일을 받는다. `failed`, `stopped`, `paused` 상태에서는 대기를 끝낸다.

`abc: false`는 ABC 악보 생성을 건너뛴다. 상태가 `created` 또는 `queued`인 동안에는 작업 상태만 조회한다. ACE Music 0.1.2는 생성 시작 전에는 이벤트 파일이 없어 이벤트 조회에 HTTP 400을 반환할 수 있다.

작업을 만든 인증 범위에서만 조회와 취소를 허용한다. 인증을 끄면 로컬 호출자는 같은 범위를 공유한다. 모델 제한 토큰은 후속 요청에 `x-apibond-model: ace-music-v1-flash`를 함께 보낸다. 워커가 재시작하거나 상태 캐시에서 ID가 사라지면 404를 반환한다. 이때도 곡은 ACE Music 라이브러리에 남는다.

[공식 HTTP API](https://github.com/ACE-Music/ACE-Music-V1-Flash/blob/main/docs/i18n/ko/docs/API.md)와 [모델 이용 조건](https://huggingface.co/ACE-Music/ACE-Music-V1-Flash/blob/main/LICENSE)을 참조한다.
