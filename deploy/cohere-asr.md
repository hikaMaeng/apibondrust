# Cohere Transcribe 2 로컬 전사

이 예제는 ApiBond의 `/v1/audio/transcriptions`에 `cohere-transcribe-2.0`(2B)과 `cohere-transcribe-2.0-nano`(450M)를 추가한다. 모델을 지정한 요청만 로컬 CrispASR로 보낸다. 두 모델은 한국어와 단어 시각을 지원하며 Apache 2.0으로 배포된다. [Cohere 모델 발표](https://docs.cohere.com/v2/changelog/transcribe-2)

## 로컬 백엔드 기동

Windows용 CrispASR v0.8.57 `crispasr-windows-x86_64-cpu.zip`을 풀고 `cohere-transcribe-2-q8_0.gguf`, `cohere-transcribe-2-nano-q8_0.gguf`를 준비한다. CPU 스레드는 모델당 6개, ApiBond 슬롯은 모델당 1개다. 각 프로세스는 독립적으로 요청을 받는다. [CrispASR 릴리스](https://github.com/CrispStrobe/CrispASR/releases/tag/v0.8.57) · [2B GGUF](https://huggingface.co/cstr/cohere-transcribe-2.0-GGUF) · [Nano GGUF](https://huggingface.co/cstr/cohere-transcribe-2.0-nano-GGUF)

각 명령을 별도 서비스 또는 콘솔에서 시작한다. 파일 경로는 설치 위치에 맞춘다.

```powershell
& $crispAsrExe --server --host 127.0.0.1 --port 18765 --no-gpu --threads 6 --server-workers 1 --model $cohere2bGguf
& $crispAsrExe --server --host 127.0.0.1 --port 18766 --no-gpu --threads 6 --server-workers 1 --model $cohereNanoGguf
```

두 `/health`가 `200`을 반환하면 [설정 예제](cohere-asr.example.json)의 `backends`와 `models` 키를 기존 설정에 추가한다. `voice-asr`과 `voice-tts`는 기존 Voice 서버를 계속 사용한다. 새 공개 모델은 ApiBond 게이트웨이와 워커를 재시작해야 목록에 뜬다. 현재 릴리스에서 `/admin/reload`만 호출하면 `409 restart_required`가 반환된다. 운영 적용은 재시작이 가능한 때에 [배포 절차](README.md)에 따라 진행한다.

## 단어 시각 요청

```powershell
curl.exe --fail-with-body http://127.0.0.1:18180/v1/audio/transcriptions `
  -F 'file=@sample.wav' -F 'model=cohere-transcribe-2.0' -F 'language=ko' `
  -F 'response_format=verbose_json' -F 'timestamp_granularities[]=word'
```

`segments[].words[]`의 `start`와 `end`는 입력 오디오 시작부터 잰 초다. `response_format=json`은 `text`를 반환한다. 자막 형식은 `srt`와 `vtt`다. `language=auto`로 요청하면 현재 CrispASR의 `verbose_json`에는 `language`가 `auto`로 표시된다.
