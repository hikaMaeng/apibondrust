# 운영 배포와 로컬 개발

저장소 루트에서 개발을 마칠 때 배포 후보를 준비합니다. [배포 절차](../../deploy/helios/README.md)의 Git 및 시험 조건을 확인하세요.

```powershell
powershell -NoProfile -File .\deploy\helios\Deploy-Helios.ps1 -Prepare
powershell -NoProfile -File .\deploy\helios\Deploy-Helios.ps1 -CheckCandidate
```

운영 전환 시 아래 명령이나 대시보드의 `npm run deploy`를 실행합니다.

```powershell
powershell -NoProfile -File .\deploy\helios\Deploy-Helios.ps1
```

운영 접속 주소는 `https://apibond.neurondev.net/admin/`입니다. 로컬 Docker 개발이 필요한 경우 Docker Desktop과 별도 테스트용 APIBOND 설정으로 다음 명령을 실행합니다.

```powershell
powershell -NoProfile -File .\dashboard\start-dashboard.ps1 -DockerDevelopment
```

`-BridgeOnly`는 로컬 개발용 브리지만 시작합니다. 운영 전달 포트와 겹치지 않는 테스트 환경에서 실행하세요.

대시보드 네트워크는 기본 주소 풀의 여유와 관계없이 `10.253.243.0/29`를 사용합니다. 다른 네트워크가 이 대역을 사용 중이면 `DASHBOARD_DOCKER_SUBNET`에 빈 대역을 지정하세요.

대시보드에서 재기동을 확인하면 운영 스크립트가 진행 중인 요청을 기다립니다. 대기가 시간 초과되면 재기동이 중단됩니다. Windows 운영 설정은 `work/live/apibond.json`과 `work/live/ruvent-server.json`에 있습니다. 대시보드 브리지 로그는 `dashboard/work/bridge.stderr.log`에 있습니다.

대시보드 컨테이너를 내리려면 `dashboard`에서 `docker compose stop dashboard`를 실행합니다.

## 백엔드 관리

[백엔드 정의](../apps/dashboard/src/front/settings/backends/index.tsx#L10)에서 목록의 백엔드를 선택하거나 **백엔드 추가**를 누른다. 기본 URL, 지원 API, 동시 요청 수와 인증 방식을 입력한 뒤 **저장하고 적용**을 누른다. 상태·대기열 확인 경로와 헤더는 **상태 확인 경로와 헤더**에서 편집한다. 인증을 선택하면 운영 환경에 등록된 환경 변수 이름을 입력한다.

백엔드 ID는 추가할 때 정한다. 모델에 연결된 백엔드는 폼에 모델 이름이 표시된다. 삭제하려면 **모델·노드**에서 연결을 해제하고 저장한 뒤 **백엔드 삭제**를 누른다.

## 모델·MCP 편집

**모델·노드**에서 모델과 노드 연결을 편집한다. 새 백엔드는 **백엔드 정의**에서 저장한 뒤 모델에 연결한다. **분류·자동 라우팅**에서는 업스트림에 로드된 모델과 apibond 매핑을 확인하고 `routing.auto`와 `decisions`를 편집한다. `null`을 입력하면 이 설정을 제거한다.

**MCP 프로필**에서 모델의 `mcpServers` JSON을 편집합니다. 모델 이름을 바꾸면 프로필도 함께 이동합니다. 모델을 삭제하면 프로필을 백업한 뒤 제거합니다.

**저장하고 적용**은 실행 중인 릴리스의 검사를 먼저 거칩니다. 모델 연결 변경은 `/admin/reload`로 적용합니다. 모델 카탈로그, 분류 설정 또는 MCP 프로필 적용에 재시작이 필요하면 진행 중인 요청이 끝난 뒤 게이트웨이와 워커만 다시 시작합니다. 각 변경의 원본은 `work/live/.dashboard-settings/<작업 ID>/before`에 보관합니다.
