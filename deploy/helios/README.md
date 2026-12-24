# 헬리오스 운영 배포

2026-12-23에 APIBOND 운영 서버와 대시보드를 헬리오스 Windows로 이전했다. 공개 주소는 [API](https://apibond.neurondev.net/v1), [대시보드](https://apibond.neurondev.net/admin/)이다.

운영 폴더는 `C:\Users\USER\Desktop\APIBond`이며 실행 파일은 `app`, 예약 작업 스크립트는 `ops`, 출력 로그는 `logs`에 있다. 운영 폴더와 다른 볼륨의 `D:\APIBond-Recovery`에서 프로세스 감시와 복구 기록을 관리한다.

## 개발 후 배포

개발 PC(hikaTR)에서 변경 범위를 시험하고 커밋한 뒤 `main`으로 합친다. `main`의 작업 트리가 깨끗해야 배포를 시작한다. 헬리오스의 `app`은 실행용 설치본이다. 코드와 의존성은 개발 PC에서 빌드한다.

저장소 루트에서 아래 명령을 실행한다.

```powershell
powershell -NoProfile -File .\deploy\helios\Deploy-Helios.ps1
```

`dashboard`에서 실행하는 `npm run deploy`도 같은 명령을 호출한다.

| 순서 | 자동 실행 내용 |
| --- | --- |
| 1 | 개발 PC의 `main` 및 깨끗한 작업 트리, 헬리오스 SSH 호스트 및 현재 서비스 상태 확인 |
| 2 | HEAD의 Git 아카이브 생성, Rust 포맷·Clippy·워크스페이스 시험·릴리스 빌드 |
| 3 | `npm ci`, 대시보드 구조·Compose·문서·i18n 검사, 타입 검사·시험·운영 빌드, Python 시험 |
| 4 | `Cargo.lock`의 Ruvent Git 리비전으로 `ruvent-server` 설치, 아카이브와 파일별 SHA-256 생성 |
| 5 | `origin/main`에 시험한 HEAD 게시 및 원격 SHA 확인, SSH 전송 및 헬리오스 파일 검증 |
| 6 | 운영 설정 호환성 검사, 요청 유입 차단, 기존 요청 처리 완료 대기, 프로세스 종료 및 운영 데이터 백업 |
| 7 | 게이트웨이·워커·Ruvent 릴리스 변경, 대시보드와 브리지 교체, SYSTEM 예약 작업으로 기동 |
| 8 | 네이티브 런타임, 브리지, 대시보드와 모델 목록 정상 확인 후 유입 차단 해제 |
| 9 | HTTPS `/admin/`, 대시보드 상태, LAN 서명 `/v1/models`, `qwen38-27b` 일반 추론 및 SSE 종료, Chrome 로그인 화면 렌더링 확인 |

빌드 도구 버전은 Rust·Cargo 1.96.0, Node.js 26.4.0, npm 11.17.0, Python 3.13.15이다. 운영 브라우저 시험에는 개발 PC의 Chrome과 Playwright 1.59.1을 쓴다. `deploy.py`의 버전 검사와 잠금 파일을 함께 관리한다. 대시보드 빌드의 Git Bash는 개발 PC의 Git 설치에서 찾는다. 헬리오스의 Node.js와 Python 버전도 릴리스 메타데이터와 대조한다.

배포 ID는 UTC 시각과 Git SHA의 앞 12자리로 구성한다. 배포 명령은 다른 배포와의 동시 실행, 변경 중인 소스, 빌드·시험 오류 및 호스트 불일치 시 중단한다. 단계 5에서 게시할 때 일반 Git push를 사용하므로 원격을 덮어쓰지 않는다.

기능별 시험은 개발 과정에서 수행하며 화면 수정이 있으면 배포 후 실제 운영 페이지에서 브라우저로 확인한다. 완료 보고에는 Git SHA, 배포 ID, 자동 시험 결과와 변경 기능의 확인 결과를 남긴다.

Ruvent 0.3.0은 저널이 없다. 0.3.0을 처음 배포할 때 단계 7에서 `ruvent-server.json`의 저널 항목을 지우고, 이전 코드로 복구하면 백업한 설정을 되돌린다. 리허설은 설정을 바꾸지 않는다.

## 상태 확인과 재개

```powershell
# 현재 호스트, 서비스와 작업 트리 상태를 확인한다.
.\deploy\helios\Deploy-Helios.ps1 -CheckOnly

# 현재 운영 코드와 동일한 파일로 실제 교체 절차를 시험한다. 운영 중단이 발생한다.
.\deploy\helios\Deploy-Helios.ps1 -Rehearse

# 실제 배포 ID로 연결을 끊은 작업의 결과를 확인하고 검증한다.
.\deploy\helios\Deploy-Helios.ps1 -ResumeRun <배포-ID>
```

`-CheckOnly`는 작업 트리가 dirty여도 운영 상태를 출력한다. 실제 소스 배포는 깨끗한 `main`을 요구한다. `-Rehearse`는 현재 운영 중인 실행 파일과 웹 산출물을 내보내 동일한 SHA-256의 파일을 재설치한다.

이 PC의 `work/helios-deploy/runs/<배포-ID>/`에는 원본 Git 아카이브, 릴리스 ZIP, 전송 해시, 빌드 도구 버전, 시험 로그 `logs/`, `result.json`, `acceptance.json`과 브라우저 증거 `browser/`를 보관한다. 헬리오스의 `deployments/<배포-ID>/`에서는 검사용 `release.json`, 상태 `status.json`, 오류 `errors.log`, 이전 코드 `previous/` 및 데이터 `backup/`을 확인한다. 현재 설치 정보는 `app/release.json`에서 읽는다. 배포 완료 조건은 `result.json`의 `success`와 `acceptance.json`의 `passed`다.

헬리오스의 `APIBond-Deploy-<배포-ID>` 예약 작업이 SSH 접속 종료 후에도 배포를 수행한다. `APIBond-Deployment-Recovery`가 부팅 시와 5분마다 `deployments/active.json`을 확인해 중단된 배포를 최대 세 번 실행한다. 코드 교체 도중 중단되면 이전 코드와 릴리스로 복구한다. 새 코드 기동을 시작한 뒤에는 현재 운영 데이터를 사용해 같은 릴리스를 다시 기동한다. 재시도 한도에 도달하면 `status.json`과 실제 프로세스를 확인하고 원인을 수정한 뒤 같은 예약 작업을 재개한다.

백업에는 운영 설정, 암호화된 자격 증명, Ruvent 0.2 설치의 저널, 로그인 세션 및 텔레메트리 SQLite가 포함된다. 저널은 복사본 해시를 대조하고 SQLite는 `quick_check`로 검증한다. 배포는 기존 데이터 폴더에서 실행하며 새 릴리스 ZIP에는 코드만 담는다. 운영 백업의 자격 파일은 출력하거나 Git에 추가하지 않는다.

## 실행 구성

| 구성 | 실행 환경 | 접속 |
| --- | --- | --- |
| 게이트웨이 | Rust Windows 실행 파일 | `192.168.0.31:18180` |
| 워커 | Rust Windows 실행 파일 | Ruvent에 접속 |
| Ruvent | Rust Windows 실행 파일 | `127.0.0.1:7400` |
| 대시보드 | Node.js 26.4.0 | `192.168.0.31:18182` |
| 대시보드 브리지 | Python 3.13.15 | `127.0.0.1:18183` |
| iPad OCR 및 서비스 중계 | Python | `127.0.0.1:18094`, `18095` |
| Surface OCR 중계 | Python | `127.0.0.1:18197` |

헬리오스의 `APIBond-Helios-*` 예약 작업은 SYSTEM 계정으로 부팅 시 실행한다. 게이트웨이·워커·Ruvent 장애 감시는 이전 운영 관리자의 보호 설정을 이어받는다.
예약 작업 스크립트의 원본은 `deploy/helios/ops`에 있다.

중앙 PC의 Nginx Proxy Manager는 `/v1/`을 헬리오스 `18181`, `/admin/`을 `18182`로 전달한다. `18181`은 중앙 프록시 IP에서 접근하는 TCP 전달 포트이며 게이트웨이 루프백 `18180`에 연결된다. 기존 LAN 서명 인증을 유지한다.

AI API의 외부 접속 주소는 `apibond.neurondev.net`으로 통일한다. 내부 AI 서비스는 LAN 주소와 포트를 사용한다.

| 중앙 PC 백엔드 | 헬리오스 연결 주소 |
| --- | --- |
| Voice TTS, ASR | `192.168.0.6:8765` |
| Unsloth Studio | `192.168.0.6:8889` |
| ACE Music | `192.168.0.6:23765` |
| ComicAI Klein | `192.168.0.6:18890` |
| Meshes | `192.168.0.6:18781` |
| Modu | `127.0.0.1:18765` → `192.168.0.6:18765` |

중앙 PC의 Windows TCP 전달 규칙과 방화벽은 헬리오스 `192.168.0.31`만 허용한다. 현재 운영 APIBOND의 Modu 전용 토큰은 루프백 주소에서만 설정할 수 있어 헬리오스의 Windows TCP 전달을 사용한다. ACE Music은 확인 당시 중앙 서버가 응답하지 않았다.

### 옛 게이트웨이 주소

중앙 PC의 옛 주소 `:18180`은 Windows TCP 전달(`netsh portproxy`)로 헬리오스 `192.168.0.31:18180`에 넘긴다. LAN에서 들어오는 접속은 방화벽 규칙 `APIBond old gateway forward TCP 18180`이 `192.168.0.0/24`만 허용한다. 관리자 PowerShell에서 다음 두 명령으로 만든다.

```powershell
netsh interface portproxy add v4tov4 listenaddress=0.0.0.0 listenport=18180 connectaddress=192.168.0.31 connectport=18180
```

```powershell
New-NetFirewallRule -DisplayName 'APIBond old gateway forward TCP 18180' -Direction Inbound -Action Allow -Protocol TCP -LocalAddress 192.168.0.6 -RemoteAddress 192.168.0.0/24 -LocalPort 18180
```

헬리오스는 이 경로의 접속자를 `192.168.0.6`으로 본다. 루프백에서만 받는 관리 API와 음악 API는 옛 주소로 호출할 수 없다. 관리 화면은 `https://apibond.neurondev.net/admin/`을 쓴다. 옛 대시보드 주소 `18182`는 없앴다.

### 사용하지 않는 SSH 터널

2026-12-24에 예약 작업 `ApibondRust-Helios-LegacyEndpoints`, `-Surface-Link`, `-Backend-Relay`를 비활성화했다. 스크립트 `Forward-OldEndpoints.ps1`, `Surface-Link.ps1`, `Backend-Relay.ps1`은 남겨 두었다. Surface OCR은 장비가 응답하지 않아 꺼 둔 상태다. 장비가 돌아오면 헬리오스에서 직접 연결하도록 다시 설정한다. 그때까지 헬리오스의 `18197` 상태 확인은 503이다.

이전 APIBOND 서버와 대시보드 자동 시작 작업은 비활성화했다.

## 운영 확인

중앙 PC 저장소에서 실행한다.

```powershell
.\deploy\helios\Status.ps1
```

현재 운영 설정과 데이터는 헬리오스 `app\work\live` 및 `app\dashboard`에 있다. 중앙 PC에 보존된 이전 설정을 운영본으로 덮어쓰지 않는다. 기존 Docker 대시보드는 중지 상태로 보관했다.

## 이전 검증 기록

- 최종 사본 87개 파일 SHA-256 대조 완료, 로그인 및 텔레메트리 SQLite 무결성 검사 성공
- HTTPS 대시보드 및 상태 API HTTP 200, 외부 무인증 추론 API HTTP 401, LAN 서명 인증 HTTP 200
- `qwen38-27b` 일반 추론 종료 사유 `stop`, SSE 종료 신호 `[DONE]` 수신
- iPad OCR 및 서비스 중계 상태 HTTP 200, `apple-embedding-en` 추론 HTTP 200 및 512차원 응답
- Surface OCR 장비는 이전 전부터 연결되지 않았으며 헬리오스 중계 상태는 HTTP 503

중앙 PC 원본과 헬리오스의 이전 사본은 복구용으로 보관했다. 헬리오스 재부팅 및 전체 백엔드별 추론 검사는 이번 작업에서 수행하지 않았다.

## PDFit AI 연결

운영 계정 3개의 AI 서버 6행과 `books` DB의 1행을 `https://apibond.neurondev.net/v1`로 변경했다. 변경 시점에 임베딩 벡터 565,136개와 기존 물리 테이블 및 인덱스가 보존됐으며 모델과 인증 헤더도 유지했다. 이후 기존 `omnivoice` 음성 설정으로 MP3 응답을 받았고 PDFit HTTPS 상태 확인도 성공했다.
