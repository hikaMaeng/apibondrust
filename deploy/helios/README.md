# GF 운영 배포

운영 호스트는 GF(`DESKTOP-2G4A3A8`)다. 공개 주소는 [API](https://apibond.neurondev.net/v1), [대시보드](https://apibond.neurondev.net/admin/)다. 기존 배포 스크립트 경로와 npm 명령은 호환성을 위해 유지하며 모두 GF에 연결한다.

GF의 공용 바탕화면에서 `APIBond` 폴더를 연다. 실제 경로는 `C:\Users\Public\Desktop\APIBond`다. 운영 파일을 변경하려면 관리자 권한이 필요하다. `deployments`에는 배포 ID별 후보와 전환 기록이 있다. `app`에 실행 파일과 운영 데이터, `ops`에 예약 작업 스크립트, `logs`에 출력 기록을 둔다. GF는 고정 볼륨이 C: 하나뿐이어서 감시 기록도 `C:\Services\APIBond-Recovery`에 보관한다. 디스크 장애 시 두 폴더가 함께 영향을 받는다.

## 개발을 마칠 때

개발 PC에서 변경을 커밋하고 깨끗한 `main`에서 후보를 준비한다. 빌드와 시험, `origin/main` 게시, GF 전송과 압축 해제까지 이때 끝낸다. 준비 중에도 운영 서비스는 요청을 받는다.

```powershell
powershell -NoProfile -File .\deploy\helios\Deploy-GF.ps1 -Prepare
powershell -NoProfile -File .\deploy\helios\Deploy-GF.ps1 -CheckCandidate
```

`-CheckCandidate`가 `Ready`와 배포 ID, Git SHA, 버전, 전환 방식을 출력하면 준비가 끝난다. 같은 HEAD로 `-Prepare`를 다시 실행하면 아직 쓰지 않은 후보를 재검사한다. 후보가 손상됐거나 준비 후 운영본이 바뀌었다면 `-Prepare -Rebuild`로 새로 만든다. 이 옵션은 이전 실행 파일도 재사용하지 않는다.

- Git 아카이브에서 Rust 포맷, Clippy와 워크스페이스 시험을 실행한다. 대시보드의 `npm ci`, 구조·Compose·문서·i18n 검사, lint·시험·빌드와 Python 시험은 Rust 작업과 병렬로 진행한다.
- 개발 PC에 보관한 직전 운영 배포의 성공 기록, 도구 버전, Rust 빌드 입력, 빌드 절차 버전과 Ruvent 리비전이 일치하면 이전 ZIP과 실행 파일의 SHA-256을 대조한다. 모두 통과한 경우에만 게이트웨이·워커·Ruvent 실행 파일을 재사용한다. 빌드 명령이나 환경을 바꿀 때는 `deploy.py`의 `nativeRecipe`도 올린다.
- 새로 빌드할 때는 `Cargo.lock`에 고정한 Git 리비전으로 Ruvent 서버를 설치한다. 일반 Git push로 시험한 SHA를 게시하고 원격 SHA를 확인한 뒤 전송한다.
- GF는 ZIP과 파일별 SHA-256, Node.js와 Python 버전, 운영 설정 호환성 및 현재 서비스 상태를 확인한다. 후보는 `deployments/<배포-ID>/candidate`에 두며 준비 단계에서는 운영 예약 작업을 바꾸지 않는다.

Rust·Cargo 1.96.0, Node.js 26.4.0, npm 11.17.0, Python 3.13.15를 쓴다. 공식 명령은 개발 PC의 `work/helios-deploy/toolchain/node-v26.4.0-win-x64`가 있으면 그곳의 Node.js와 npm을 먼저 찾는다. 브라우저 시험에는 Chrome과 Playwright 1.59.1을 사용한다.

## 운영 전환

```powershell
powershell -NoProfile -File .\deploy\helios\Deploy-GF.ps1
```

`dashboard`의 `npm run deploy`도 같은 명령이다. 기본 명령은 준비된 후보만 사용한다. 후보가 없거나 작업 트리에 변경이 남았거나 로컬과 원격 `main`이 후보의 SHA와 다르면 중단한다. GF에서 후보의 무결성, 준비 당시 운영 리비전과 현재 상태를 다시 확인한다.

| 전환 방식 | 운영 동작 |
| --- | --- |
| `unchanged` | 설치 파일이 같으면 릴리스 기록만 갱신한다. 실행 중인 프로세스와 네이티브 릴리스 ID는 그대로 둔다. |
| `front` | `web/front`만 다르면 화면 파일을 교체하고 시작 시 화면 파일명을 읽는 대시보드만 재기동한다. 내부 검사에 실패하면 이전 화면을 복구한다. |
| `full` | 나머지 변경과 리허설은 전체 교체 절차를 따른다. |

전체 교체 때는 최대 30분 동안 서비스를 유지하며 진행 중인 요청과 대기열이 비기를 기다린다. 유입을 차단한 뒤 남은 요청을 재확인하고 프로세스를 종료한다. 운영 데이터를 백업한 다음 코드와 실행 파일을 교체한다. SYSTEM 예약 작업으로 기동한 뒤 런타임, 브리지, 대시보드와 모델 목록을 확인하고 유입을 다시 연다. Ruvent 0.2에서 이전할 때는 저널 설정을 제거한다. 교체 중 복구하면 백업한 설정을 되돌린다.

전환 후 HTTPS `/admin/`과 상태 API를 확인한다. `/v1/models`는 LAN 직접 접속으로 200을, 도메인 무인증 요청으로 토큰 정책에 따른 401 또는 200을 확인한다. LAN에서 `qwen38-27b` 일반 추론 및 SSE 종료 확인과 Chrome 로그인 화면 검사는 병렬로 실행한다. 화면 변경이 있으면 운영 브라우저에서 변경한 기능도 직접 검증한다.

배포 ID는 UTC 시각과 Git SHA 앞 12자리로 구성한다. 로컬 `work/helios-deploy/gf-candidate.json`이 후보를 가리킨다. 실행 폴더의 `preparation.json`에는 준비 단계별 시간, `acceptance.json`에는 전환 명령에서 공개 응답 확인까지 걸린 시간과 검증 완료까지의 시간을 초 단위로 기록한다. 재개하면 재개 시점부터 잰다. 서비스 중단 시간은 별도로 측정해야 한다.

## 상태 확인과 재개

```powershell
# 현재 호스트, 서비스와 작업 트리 상태를 확인한다.
.\deploy\helios\Deploy-GF.ps1 -CheckOnly

# 현재 운영 코드와 동일한 파일로 실제 교체 절차를 시험한다. 운영 중단이 발생한다.
.\deploy\helios\Deploy-GF.ps1 -Rehearse

# 실제 배포 ID로 연결을 끊은 작업의 결과를 확인하고 검증한다.
.\deploy\helios\Deploy-GF.ps1 -ResumeRun <배포-ID>
```

`-CheckOnly`는 작업 트리가 dirty여도 운영 상태를 출력한다. `-Rehearse`는 현재 운영 중인 실행 파일과 웹 산출물을 내보내 동일한 SHA-256의 파일을 재설치한다. `-ResumeRun`은 전환 요청을 받은 `queued` 상태부터 재개한다. `prepared` 상태는 기본 명령으로만 전환한다.

이 PC의 `work/helios-deploy/runs/<배포-ID>/`에는 원본 Git 아카이브, 릴리스 ZIP, 전송 해시, 빌드 도구 버전, 시험 로그 `logs/`, `result.json`, `acceptance.json`과 브라우저 증거 `browser/`를 보관한다. GF의 `deployments/<배포-ID>/`에서는 검사용 `release.json`, 상태 `status.json`, 오류 `errors.log`, 이전 코드 `previous/` 및 데이터 `backup/`을 확인한다. 현재 설치 정보는 `app/release.json`에서 읽는다. 배포 완료 조건은 `result.json`의 `success`와 `acceptance.json`의 `passed`다.

GF의 `APIBond-Deploy-<배포-ID>` 예약 작업이 SSH 접속 종료 후에도 배포를 수행한다. `APIBond-Deployment-Recovery`가 부팅 시와 5분마다 `deployments/active.json`을 확인해 중단된 배포를 최대 세 번 실행한다. 코드 교체 도중 중단되면 이전 코드와 릴리스로 복구한다. 새 코드 기동을 시작한 뒤에는 현재 운영 데이터를 사용해 같은 릴리스를 다시 기동한다. 재시도 한도에 도달하면 `status.json`과 실제 프로세스를 확인하고 원인을 수정한 뒤 같은 예약 작업을 재개한다.

백업에는 운영 설정, 암호화된 자격 증명, Ruvent 0.2 설치의 저널, 로그인 세션 및 텔레메트리 SQLite가 포함된다. 저널은 복사본 해시를 대조하고 SQLite는 `quick_check`로 검증한다. 배포는 기존 데이터 폴더에서 실행하며 새 릴리스 ZIP에는 코드만 담는다. 운영 백업의 자격 파일은 출력하거나 Git에 추가하지 않는다.

## 실행 구성

| 구성 | 실행 환경 | 접속 |
| --- | --- | --- |
| 게이트웨이 | Rust Windows 실행 파일 | `192.168.0.128:18180` |
| 워커 | Rust Windows 실행 파일 | Ruvent에 접속 |
| Ruvent | Rust Windows 실행 파일 | `127.0.0.1:7400` |
| 대시보드 | Node.js 26.4.0 | `192.168.0.128:18182` |
| 대시보드 브리지 | Python 3.13.15 | `127.0.0.1:18183` |
| iPad OCR 및 서비스 중계 | Python | `127.0.0.1:18094`, `18095` |
| Surface OCR 중계 | Python | `127.0.0.1:18197` |

GF의 `APIBond-GF-*` 예약 작업은 SYSTEM 계정으로 부팅 시 실행한다. 게이트웨이·워커·Ruvent 장애 감시는 이전 운영 관리자의 보호 설정을 이어받는다.
예약 작업 스크립트의 원본은 `deploy/helios/ops`에 있다.

중앙 PC의 Nginx Proxy Manager(NPM)가 도메인과 HTTPS를 관리한다. NPM은 HTTP로 `/v1/`을 GF `18181`, `/admin/`을 `18182`로 전달한다. 게이트웨이가 두 번째 포트 `192.168.0.128:18181`을 직접 연다. 이 포트는 `runtime.signed_ingress.proxy_ip`에 설정한 중앙 PC(`192.168.0.6`)에서 들어온 `/v1/` 요청만 받는다. NPM은 클라이언트가 보낸 표시를 덮어써서 `X-Apibond-Domain: 1`을 하나만 보낸다. 게이트웨이는 이 표시가 없거나 잘못되면 요청을 거부한다. 도메인 요청에는 LAN에서도 토큰 정책을 적용한다. 설정 이름은 이전 버전과 호환되도록 유지한다. 관리 API는 이 포트에 등록하지 않는다.

전체 교체 시 배포 스크립트가 기존 `18181 → 127.0.0.1:18180` 전달 규칙을 확인하고 제거한다. 예상과 다른 대상이 있으면 전환을 중단한다. 복구 시 `prior-ingress.json`과 백업한 `apibond.json`으로 이전 설정과 전달 규칙을 복원한다. 새 게이트웨이의 두 포트는 같은 프로세스가 열어야 한다.

GF는 워커 하나를 실행한다. 처음 전환할 때 `events.part_memory_bytes`가 없으면 조각 저장에 256 MiB를 배정한다. 운영자가 지정한 값은 0도 유지한다. 워커 수를 늘리기 전에는 0으로 설정하고 조각 폴더를 공유해야 한다.

AI API의 외부 접속 주소는 `apibond.neurondev.net`으로 통일한다. 내부 AI 서비스는 LAN 주소와 포트를 사용한다.

| 중앙 PC 백엔드 | GF 연결 주소 |
| --- | --- |
| Voice TTS, ASR | `192.168.0.6:8765` |
| Unsloth Studio | `192.168.0.6:8889` |
| ACE Music | `192.168.0.6:23765` |
| Meshes | `192.168.0.6:18781` |

중앙 PC의 Windows TCP 전달 규칙과 방화벽은 GF `192.168.0.128`만 허용한다. Voice 포트는 Voice 배포 절차에서 관리한다.

### 옛 게이트웨이 주소

중앙 PC의 옛 주소 `:18180`은 Windows TCP 전달(`netsh portproxy`)로 GF `192.168.0.128:18180`에 넘긴다. LAN에서 들어오는 접속은 방화벽 규칙 `APIBond old gateway forward TCP 18180`이 `192.168.0.0/24`만 허용한다. 관리자 PowerShell에서 다음 두 명령으로 만든다.

```powershell
netsh interface portproxy add v4tov4 listenaddress=0.0.0.0 listenport=18180 connectaddress=192.168.0.128 connectport=18180
```

```powershell
New-NetFirewallRule -DisplayName 'APIBond old gateway forward TCP 18180' -Direction Inbound -Action Allow -Protocol TCP -LocalAddress 192.168.0.6 -RemoteAddress 192.168.0.0/24 -LocalPort 18180
```

이 경로로 접속하면 GF에 보이는 클라이언트 주소는 `192.168.0.6`이다. 관리 API와 음악 API는 루프백 요청만 받으므로 옛 주소로 호출할 수 없다. 관리 화면은 `https://apibond.neurondev.net/admin/`을 쓴다. 옛 대시보드 주소 `18182`는 없앴다.

## 운영 확인

중앙 PC 저장소에서 실행한다.

```powershell
.\deploy\helios\Status.ps1
```

현재 운영 설정과 데이터는 GF `app\work\live` 및 `app\dashboard`에 있다. 중앙 PC에 보존된 이전 설정을 운영본으로 덮어쓰지 않는다. 헬리오스의 LM Studio는 독립 추론 서버로 계속 사용한다. GF의 `qwen-helios` 백엔드가 `192.168.0.31:1234`로 요청한다.
