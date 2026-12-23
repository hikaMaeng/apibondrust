# 이미지로 3D 모델 만들기

운영 현황에서 [3D 메쉬](../src/front/model-routing/index.tsx#ModelRouting) 탭을 열고 **3D 생성 테스트**를 누른다. 관리자 주소 끝에 `#overview/mesh`를 붙이면 이 탭이 바로 열린다. 테스트 화면에서는 API 목록의 **이미지 → 3D**를 선택한다.

모델 목록에서 `vision-flito-3d` 또는 `triposr-onnx`를 고른다. PNG 또는 JPEG 한 장을 선택한 뒤 **생성**을 누른다. 웹 화면의 입력 한도는 10 MiB다.

[운영 현황](../src/front/overview/index.tsx#Overview)에 **새 버전 열기**가 보이면 필요한 생성 결과를 먼저 내려받는다. 이 버튼은 현재 탭을 유지한 채 페이지를 다시 불러온다. **새로고침**은 상태 정보만 갱신한다.

| 설정 | 동작 |
| --- | --- |
| vision-flito-3d | 메시 해상도 128, 256(기본값), 512 |
| triposr-onnx | 메시 해상도 64(기본값), 128. 배경이 투명한 PNG를 권장한다. |
| GLB | 마우스로 회전하고 휠로 확대한다. **정면 보기**로 시점을 초기화한다. |
| PLY, OBJ | 파일로 내려받는다. PLY에는 삼각형 메시가 들어 있다. |

모델을 바꾸면 원본 이미지는 유지되고 해상도는 새 모델의 기본값으로 바뀐다. 이전 결과는 모델이나 옵션을 바꾸기 전에 내려받는다. 원본에서 가린 부분은 모델이 추정한다. 내려받은 파일에는 아바타 뼈대나 표정 제어 정보가 없다. 브라우저를 새로 고치거나 이미지를 교체하면 이전 결과를 다시 받을 수 없다.

## 요청 경로

[테스트 화면](../src/front/checks/mesh/index.tsx#MeshFields)은 [meshModel](../../../packages/dashboard_domain/src/front/model/mesh/index.ts#meshModel)에 파일과 생성 상태를 보관한다. [뷰어](../src/front/checks/mesh/viewer.ts#preview)는 GLB를 열 때만 불러온다. 재질 없이 정점 색상만 있는 GLB는 그 색상을 그대로 그린다. 내려받는 원본은 변경하지 않는다. 외부 주소의 리소스는 읽지 않는다.

[관리자 서버](../src/server/native/mesh/index.ts#mountMeshRoute)가 로그인과 출처 검사 후 `POST /api/native/mesh`를 브리지로 보낸다. [브리지](../../../host/mesh_checks/__init__.py#serve_mesh)는 모델 목록과 입력을 확인하고 게이트웨이의 `POST /v1/images/edits`로 보낸다. 응답은 바이너리다. 백엔드의 `openai` 설정을 유지하고 관리자 화면에서만 분류를 바꾼다. 브리지의 `MESH_OPTIONS`는 게이트웨이가 공개하는 모델 중 3D로 표시할 이름과 해상도를 정한다. 관리자 화면은 서버에 시드를 보내지 않는다.

독립 서버 Meshes가 추론 엔진을 선택하고 실행한다. APIBOND는 등록한 `meshes` 백엔드에 요청을 중계한다. 개요의 상태는 백엔드 연결 상태이며 개별 모델의 준비 상태는 Meshes의 `GET /v1/models`에서 확인한다.
