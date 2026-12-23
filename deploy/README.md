# Windows 운영 배포

apibond는 전용 ruvent 이벤트 서버와 워커, 게이트웨이를 한 릴리스로 설치한다. 운영 게이트웨이의 추론·관리 HTTP 포트는 `18180`, 이벤트 서버 주소는 `127.0.0.1:7400`이다. 채팅 등 다른 앱은 각자의 이벤트 서버 주소와 설정을 사용한다.

현재 운영 환경은 헬리오스다. 실제 운영 배포는 [헬리오스 배포 절차](helios/README.md)에 따라 `powershell -NoProfile -File .\deploy\helios\Deploy-Helios.ps1`로 실행한다. 아래 설치 및 프로세스 관리 명령은 로컬 시험과 운영 장애 진단에 쓰는 저수준 명령이다.

## 릴리스 만들기

apibondrust 루트에서 실행한다. 게이트웨이와 워커는 `Cargo.lock`으로 빌드하고, 이벤트 서버는 ruvent `v0.2.1` 태그로 설치한다.

~~~powershell
$releaseName = "apibond-20261202-1"
cargo build --locked --release -p apibond-gateway -p apibond-worker --target-dir target/apibond-release-app
cargo install --git https://github.com/hikaMaeng/ruvent.git --tag v0.2.1 --locked --root target/apibond-release-server ruvent-server
python deploy/package-live.py $releaseName --app-bin-dir target/apibond-release-app/release --server-exe target/apibond-release-server/bin/ruvent-server.exe
~~~

생성 경로는 `work/live/releases/<릴리스명>/`이다. 세 실행 파일과 `binaries.json`을 함께 설치한다. 별도 검증을 마친 ruvent 실행 파일을 설치할 때는 그 경로와 `--server-sha256`을 넘긴다. 동일한 릴리스명으로 기존 파일을 덮어쓰지 않는다.

## 설정과 프로세스

처음 구성할 때는 `apibond.example.json`과 `deploy/ruvent-server.example.json`을 참고해 `work/live/apibond.json`, `work/live/ruvent-server.json`을 마련한다. 기존 설치에서 업그레이드할 때는 설정, `token`, `journal` 및 parts 경로를 유지한다. 게이트웨이와 워커가 참조하는 `events.servers`에는 전용 이벤트 서버 주소 한 개를 둔다. 기존 운영 설치에서 이벤트 자격은 `work/live/token`에서 읽는다. 관리 토큰은 같은 Windows 계정에 연결된 `admin-token.dpapi`를 읽는다. 새로 설정할 때는 `set-admin-token` 명령의 표준 입력에 토큰을 전달한다.

~~~powershell
python deploy/apibond-live.py start --release $releaseName
python deploy/apibond-live.py status
python deploy/apibond-live.py stop
python deploy/apibond-live.py restart
~~~

시작은 이벤트 서버, 워커, 게이트웨이 순이다. 종료는 활성·대기 요청이 없어질 때까지 기다린 뒤 게이트웨이, 워커, 이벤트 서버 순서로 각 프로세스를 정상 종료한다. 처리 중 요청을 기다리지 않고 교체할 때는 `--skip-drain`을 붙인다. 이 경우 종료 유예를 넘긴 요청은 끊길 수 있다. `managed-runtime.json`에 관리 중인 프로세스와 릴리스를 기록하고 `runtime-logs/`에 출력과 오류를 남긴다.

## Windows 로그인 시 시작

현재 운영 Windows 계정으로 자동 시작을 등록한다. 작업은 로그인 시 저장된 릴리스에서 세 프로세스를 시작한다. 같은 프로세스가 이미 실행 중이면 PID를 유지한다.

~~~powershell
.\deploy\apibond-autostart.ps1 -Action Register
.\deploy\apibond-autostart.ps1 -Action Status
.\deploy\apibond-autostart.ps1 -Action Unregister
~~~

등록과 해제는 반복 실행할 수 있다. 해제는 다음 로그인 때 시작하는 작업만 제거한다. 자동 시작의 표준 출력과 오류는 `runtime-logs/logon-*.log`에서 확인한다.

## 장애 감시

대시보드의 Windows 관리 모듈은 브라우저를 닫아도 동작한다. 게이트웨이와 워커에는 감시 작업을 추가하지 않는다.

* [웹 감시기](../dashboard/host/supervision/web/check.py)는 로그인 시 Windows 작업 `ApibondRust-Dashboard-Monitor`로 실행된다. 처음 설치할 때 `dashboard/host/supervision/web/install.ps1 -WebPort 18182 -BridgePort 18183`에 실제 호스트 포트를 지정한다. 상태와 이력은 `%LOCALAPPDATA%\ApiBond\dashboard-monitor` 아래 `status.json`과 `events.jsonl`에서 확인한다. 점검 중에는 이 폴더에 `maintenance` 파일을 두면 웹과 브리지 감시를 일시 중지한다.
* 1분마다 웹의 `/health`와 브리지의 인증 전 응답을 확인한다. 3회 연속 실패하면 Compose 프로젝트와 서비스, 작업 폴더를 대조한다. 실행 중인 웹 컨테이너는 Docker 상태가 `unhealthy`이고 포트가 일치할 때만 재시작한다. 종료 코드가 0, 137, 143이면 그대로 둔다. 브리지에 연결할 수 없고 포트가 닫혔을 때는 `-BridgeOnly`로 시작한다. 각 구성 요소마다 15분에 두 번까지만 복구를 시도한다.
* [프로세스 감시기](../dashboard/host/supervision/native/watch.py)는 보호 설정이 있는 설치에서 Ruvent, 워커, 게이트웨이의 프로세스 핸들을 각각 받는다. 정상 종료 시 함께 끝난다. 비정상 종료 시 `managed-runtime.json`의 `protection.home`에 종료 코드, 오류 파일 경로와 복구 결과를 남긴다. [운영 관리자](ruvent_recovery.py)는 종료한 프로세스와 현재 관리 대상의 생성 시각, 릴리스와 볼륨을 대조하고 해당 프로세스만 시작한다. 워커와 게이트웨이는 Ruvent가 포트를 연 뒤 시작한다.
* Ruvent를 시작하기 전에는 저널 식별자, 잠금, 쓰기와 동기화도 확인한다. 저널을 복사해 CRC를 검사한 뒤 복사본에서 같은 릴리스를 실행해 복구 여부를 판단한다. 자동 복구 시 원본의 사본은 `incident-<생성시각>`에 보존한다.
* 복구가 막히면 `events.jsonl`, `watch.log`, `replay.log`와 서버의 `stderr.log`를 확인한다. 손상되거나 사라진 저널을 빈 폴더로 대체하지 않는다. 원인을 해결한 뒤 `python deploy/apibond-live.py start --component server`로 기존 저널을 검증하고 시작한다. 감시기는 15분에 두 번까지만 자동 기동을 시도한다.

이벤트 서버 관찰 연결이 모두 끊기면 게이트웨이의 `/healthz`와 `/admin/healthz`는 HTTP 503과 `event_servers_observed=0`을 반환한다. 복구 후에는 HTTP 200과 연결 수를 확인하고 `/status`에서 워커 설정을 대조한다.

격리 시험은 `python tests/live/ruvent_recovery.py <릴리스 폴더> <임시 폴더>`로 실행한다. 임시 폴더는 로컬 앱 데이터와 다른 볼륨에 둔다. 웹 감시 조건은 `python dashboard/host/supervision/web/test_check.py`로 확인한다.

## 업그레이드와 복구

기존 설정과 저널의 복사본, 직전 릴리스를 확보한다. 이벤트 서버를 바꿀 때는 저널 복사본으로 새 서버와 직전 서버가 모두 기동되는지 확인한다.

교체 전에 게이트웨이로 들어오는 새 요청을 막고 진행 중인 응답이 끝날 때까지 기다린다. 저널은 미처리 요청을 복구하지만 이미 발송한 응답 조각과 종료 신호는 보관하지 않는다. 스트리밍 도중 이벤트 서버를 재시작해 잃어버린 조각은 재연결해도 돌아오지 않는다.

이벤트 서버와 워커, 게이트웨이를 모두 새 릴리스로 교체할 때는 다음 명령을 쓴다.

~~~powershell
python deploy/apibond-live.py restart --release $releaseName
~~~

이벤트 서버를 그대로 두고 워커와 게이트웨이만 교체할 때는 범위를 `apps`로 지정한다.

~~~powershell
python deploy/apibond-live.py restart --component apps --release $releaseName
~~~

이전 소비자로 되돌릴 때는 같은 명령에 직전 릴리스명을 넘긴다. 이벤트 서버까지 복구할 때는 호환성을 확인한 세 실행 파일을 한 릴리스로 준비하고 `restart --release <복구_릴리스명>`을 실행한다. 기본 복구 기준은 현재 저널이다. 예전 복사본으로 되돌리면 그 뒤의 기록이 빠지므로 저널 교체는 별도로 판단한다.

배포 뒤 `18180/healthz`와 `18180/status`를 확인한다. 이어 실제 모델로 일반 추론과 SSE 요청을 보내 HTTP 200, 선택된 백엔드, SSE의 `[DONE]`을 확인한다. 라우팅 세션과 상태 핸들 매핑은 워커 메모리에 있다. 워커 교체 전에는 해당 세션의 지속 여부를 확인한다.
