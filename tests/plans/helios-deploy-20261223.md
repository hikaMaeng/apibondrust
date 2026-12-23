# 헬리오스 배포 시험 계획

작성일 2026-12-23

## 목표와 환경

개발 PC `F:\dev\apibondrust`에서 공식 배포 명령을 실행하고 헬리오스의 Windows 네이티브 APIBOND와 대시보드까지 검증한다. 운영 접속은 `https://apibond.neurondev.net`을 사용한다. 현재 미커밋 작업은 유지하므로 운영 배포 리허설에는 현재 운영 코드와 바이트가 같은 아카이브를 사용한다.

## 시험 절차

| ID | 실행 | 기대 결과 |
| --- | --- | --- |
| H01 | `Deploy-Helios.ps1 -CheckOnly` 및 dirty 상태에서 기본 명령 실행 | 운영 상태 확인, 소스 배포 중단 |
| H02 | Rust 포맷·Clippy·워크스페이스 시험·릴리스 빌드, dashboard `npm ci`·lint·test·build, 네 가지 검사, Python 호스트·감시 시험 | 각 검사와 빌드 성공 |
| H03 | `python -m unittest discover -s deploy/helios -p test_pipeline.py -v` 및 실제 빌드 파일의 ZIP 생성·검증 | 경로·해시 오류 차단, 교체와 복구 후 데이터 보존 |
| H04 | `Deploy-Helios.ps1 -Rehearse` | 릴리스 검증, 저널·SQLite 백업, 네이티브 재기동, 임시 운영 차단 해제 |
| H05 | `Deploy-Helios.ps1 -ResumeRun <배포-ID>` | 동일 배포 상태 확인, HTTPS 대시보드·LAN 모델 목록·일반 및 SSE 추론 성공, Chrome 시나리오 성공 |

## 브라우저와 운영 기록

Chrome의 새 세션에서 `/admin/?lang=ko`로 접속한다. `role=main`, `role=heading`의 관리자 로그인, `role=button`의 로그인 표시를 확인하고 스크린샷을 저장한다. 브라우저 스크립트 오류와 HTTP 응답을 확인한다.

개발 PC의 `result.json`, `acceptance.json`, `browser/report.json`, 브라우저 화면, 아카이브 SHA-256을 남긴다. 헬리오스의 `status.json`, `errors.log`, `app/release.json`, 예약 작업 상태와 백업 manifest도 확인한다.
