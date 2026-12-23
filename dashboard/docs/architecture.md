# 구성

| 경로 | 역할 |
| --- | --- |
| [apps/dashboard](../apps/dashboard/docs/architecture.md) | Node.js Express 서버와 React 화면 |
| [packages/dashboard_domain](../packages/dashboard_domain/src/common/native.ts) | 상태·테스트 결과 형식과 화면 상태 모델 |
| [host](../host/bridge.py) | Windows 루프백 브리지. 기존 운영 스크립트의 상태 조회·재기동과 게이트웨이 테스트를 호출 |
| [프로세스 감시](../host/supervision/native/watch.py) | Windows에서 이벤트 서버·워커·게이트웨이의 종료 신호를 각각 기다린다. [운영 관리자](../../deploy/ruvent_recovery.py)가 비정상 종료한 프로세스만 복구한다. |
| [웹 감시](../host/supervision/web/check.py) | Windows에서 1분마다 대시보드와 브리지를 따로 확인한다. [설치와 복구 조건](../../deploy/README.md#장애-감시) |
| [start-dashboard.ps1](../start-dashboard.ps1) | 헬리오스 배포 진입점 호출, 개발 환경의 브리지 및 Docker 기동 |

헬리오스에서는 대시보드와 브리지가 SYSTEM 계정으로 실행되고 `127.0.0.1:18183`에서 통신합니다. 로컬 Docker 개발 환경은 `host.docker.internal:18183`으로 브리지에 요청합니다. 브리지 토큰은 브라우저에 전달되지 않습니다.

apibond 게이트웨이의 제품 인터페이스는 추론 API다. 대시보드 화면에 필요한 처리는 로컬 브리지에서 맡으며, 네이티브 서버와 직접 API 클라이언트는 대시보드 없이 동작한다. 설정 적용에는 기존 `/admin/reload`를 사용한다.

모델 목록과 백엔드 가용 상태는 워커가 게이트웨이 `/status`로 보고합니다. 브리지는 워커가 보고한 SHA-256과 일치하는 `apibond.json`에서 모델 연결을 읽습니다. 일치하는 설정을 확인할 수 없으면 모델 이름만 표시합니다. 백엔드 URL과 인증 설정은 응답에 포함하지 않습니다. [모델 연결 추출](../host/model_routes.py)
