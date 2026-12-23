# Cohere ASR 연동 시험 계획

2026-12-09 KST 작성. ApiBond HTTP 전사 경로에서 두 공개 별칭으로 로컬 모델을 골라 전사한다. 새 모델의 동시 요청과 기존 Voice 경로를 확인한다.

## 환경과 재현

1. [Cohere ASR 설정](../../deploy/cohere-asr.md)대로 Windows CPU에서 2B와 Nano를 띄운다. 시험용 ApiBond는 운영과 같은 바이너리로 실행하고 루프백 포트와 Ruvent 저널을 따로 둔다. 예제의 두 백엔드와 두 모델을 시험 설정에 추가한다.
2. `/v1/models`에서 두 별칭의 `transcriptions`를 확인한다. FLEURS `ko_kr/validation`의 1616번(10.56초)과 1648번(4.68초) WAV를 모델마다 한 건씩 동시에 올린다. `language=ko`, `response_format=verbose_json`, `timestamp_granularities[]=word`를 지정한다. [FLEURS](https://huggingface.co/datasets/google/fleurs)
3. 각 응답의 HTTP 상태, `X-Apibond-Backend`, 전사문, `duration`, `segments[].words[]`를 확인한다. 단어 시각은 순서대로 나와야 하며 입력 WAV의 길이 안에 들어야 한다. `json`, `srt`, `vtt`도 각각 요청한다.
4. 동시 요청 중 `/status`를 조회한다. 두 Cohere 백엔드에서 동시에 `active=1`이 관측되고, 각 CrispASR 로그에는 첫 요청 완료 뒤 다음 요청이 들어와야 한다.
5. 운영 `18180`에서 `whisper-1` 전사와 `tts-1` MP3 스트림을 확인한다. 운영 설정 해시와 게이트웨이 PID를 기록한다. 시험 인스턴스에서 새 별칭을 리로드할 때의 상태 코드도 확인한다.
