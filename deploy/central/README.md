# 중앙 PC의 APIBond HTTPS 중계

중앙 PC의 `ApibondRust-Https-Ingress` 작업이 모든 도메인의 443을 받는다. APIBond는 접속 주소와 서명을 PROXY v2로 전달한다. 다른 도메인은 기존처럼 포트 18443의 Nginx Proxy Manager(NPM)로 보낸다.

| APIBond 연결 | 처리 경로 |
| --- | --- |
| 기본 | Python → NPM 18444 → GF |
| 네이티브 모드의 `/v1/` | Python → Go 18445 → GF 18181 |
| 네이티브 모드의 관리자 화면 | Python → Go 18445 → NPM 18444 → GF 18182 |

18445는 루프백에서만 받는다. [서명 검사](signed.go)에 성공하면 [중계기](proxy.go)가 API 요청의 인증용 헤더를 다시 작성한다. 관리자 요청은 원래 접속자의 서명과 함께 새 TLS 연결로 NPM에 보낸다. 여러 클라이언트가 같은 관리 연결을 공유하면 첫 번째 접속자의 권한이 다른 요청에 적용될 수 있다.

## 설치와 확인

개발 PC의 저장소 루트에서 Go 1.25 이상과 Python을 사용한다. GF 배포와 별개로 중앙 PC에서 실행한다.

```powershell
powershell -NoProfile -File .\deploy\central\Manage-Ingress.ps1 -Action Prepare
powershell -NoProfile -File .\deploy\central\Manage-Ingress.ps1 -Action Check
powershell -NoProfile -File .\deploy\central\Manage-Ingress.ps1 -Action Status
```

`Prepare`는 시험과 빌드를 거쳐 로그온 작업 `ApibondRust-Https-Native`를 설치하고 시작한다. 443의 경로는 그대로 둔다. `Check`는 실행 파일, 포트, 준비 상태, HTTP/2 협상, 모델 목록과 관리자 화면의 접근 제한을 확인한다.

[인증서와 정책 감시](main.go)는 NPM이 실제로 제공한 인증서와 Certbot 보관본을 대조한다. 개인 키는 원위치에서 읽는다. 인증서 갱신은 NPM에서 한다. 호스트 18 설정이 바뀌면 네이티브 경로가 비활성화된다. 재활성화하기 전에 경로, 헤더, 접근 정책과 GF 주소를 대조한 뒤 `hostPolicy`와 관련 코드 및 시험을 함께 갱신한다.

## 전환과 복구

처음 적용할 때는 업데이트한 [Python 수신기](../https-ingress.py)를 시작해야 한다. 기존 수신기를 재시작하면 다른 도메인의 연결도 끊기므로 운영자가 전환 시점을 정한다. 이후에는 아래 명령으로 새 APIBond 연결만 전환한다.

```powershell
powershell -NoProfile -File .\deploy\central\Manage-Ingress.ps1 -Action Enable
```

즉시 NPM으로 돌아가려면 다음을 실행한다.

```powershell
powershell -NoProfile -File .\deploy\central\Manage-Ingress.ps1 -Action Disable
```

전환 뒤 이미 열린 연결은 유지한다. 준비 신호가 만료되거나 18445에 연결하지 못하면 새 연결을 18444로 보낸다. 전송을 시작한 요청은 재시도하지 않는다. 바이너리를 교체할 때는 먼저 `Disable`을 실행하고 18445의 연결이 끝난 뒤 네이티브 작업을 중지한다. `Prepare`와 `Check`를 다시 실행하고 운영 HTTPS를 확인한다.
