# Windows 운영 배포

apibond는 전용 ruvent 이벤트 서버와 워커, 게이트웨이를 한 릴리스로 설치한다. 운영 게이트웨이의 추론·관리 HTTP 포트는 `18180`, 이벤트 서버 주소는 `127.0.0.1:7400`이다. 채팅 등 다른 앱은 각자의 이벤트 서버 주소와 설정을 사용한다.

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
