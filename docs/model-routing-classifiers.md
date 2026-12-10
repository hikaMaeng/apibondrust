# 모델 라우팅용 분류 모델 조사

2026년 11월 30일 기준. 공식 API 문서, 공개 체크포인트, 논문과 모델 카드를 대조했다. 아래 성능 수치는 출처가 보고한 값이다. Apibond에서 분류 모델을 실행한 결과는 아직 없다.

## 먼저 비교할 모델

| 후보 | 비교 목적 | 실행 경로 |
| --- | --- | --- |
| `jev-1.14.0` | 별도 학습 없이 업무 기준을 바꿔 보는 상용 기준점 | TypeSafe `POST /v1/systemone`. 사전에 외부 전송을 승인한 평가 표본으로 호출한다. [TypeSafe 모델 문서](https://docs.typesafe.ai/models) |
| `vllm-sr/d3-lite`와 `Qwen/Qwen3.5-0.8B` | 같은 계열의 출발점에서 Decision 3.0 후처리 학습·readout의 효과를 원본 라벨 로짓과 비교 | `d3-lite`는 Apache-2.0 공개 가중치이며 0.85B다. vLLM 공식 레시피는 `0.33.0` 이상을 요구한다. 원본 모델은 마지막 입력 위치의 로짓을 직접 읽는 경로로 비교한다. [d3-lite](https://huggingface.co/vllm-sr/d3-lite) · [공식 실행 레시피](https://recipes.vllm.ai/vllm-sr/d3-lite) · [Qwen3.5-0.8B](https://huggingface.co/Qwen/Qwen3.5-0.8B) |
| `convaiinnovations/laya-multilingual` | 한국어 표본에서 작은 로컬 인코더가 동적으로 준 선택지와 판정 기준을 얼마나 잘 적용하는지 확인 | mmBERT 기반 공개 가중치, Apache-2.0. Laya SDK의 CPU 경로부터 확인한다. 범용 Laya의 ONNX 배포본을 다국어 체크포인트의 ONNX 파일로 간주하지 않는다. [다국어 Laya](https://huggingface.co/convaiinnovations/laya-multilingual) · [별도 ONNX 배포본](https://huggingface.co/verdict-models/laya) |
| `system1models/s1-llm-auto-router` | 라우팅용으로 미리 학습한 모델을 그대로 가져왔을 때 얻는 분류 신호 확인 | MIT, CPU ONNX. 5단계 난도와 업무 종류, 도구 사용 등 고정 분류를 한 번에 낸다. 저자 평가의 정답은 합성 데이터의 LLM 앙상블 투표다. 실제 저비용 모델의 합격률은 따로 맞춰야 한다. [모델 카드](https://huggingface.co/system1models/s1-llm-auto-router) |
| `intfloat/multilingual-e5-small` + 로지스틱 회귀 | 로컬 CPU와 소량의 운영 라벨로 학습하는 기준선 | MIT, 공개 ONNX. 512토큰 입력 상한과 권장 `query: ` 접두사를 지킨다. 긴 입력의 절단 손실은 입력 설계 시험에서 따로 잰다. [E5-small 모델 카드](https://huggingface.co/intfloat/multilingual-e5-small) |

로컬 1차 후보의 Hugging Face 가중치 파일이 인증 없이 HTTP HEAD에 `200`으로 응답하는 것을 확인했다. 확인한 리비전은 `d3-lite` `6c01fba14e74`, Qwen `2fc06364715b`, Laya `925d1c45bed6`, `s1-llm-auto-router` `b74c2ddfeeb6`, E5 `614241f622f5`다. E5는 `onnx/model.onnx`도 확인했다. 파일 내려받기와 런타임 동작은 첫 시험에 포함한다.

위 후보는 완성형 결정 모델, 원본 로짓, 사전학습 라우터, 자체 학습 임베딩 분류기를 모두 포함한다. CPU와 GPU의 실행 시간이 비슷해도 생성 서버와 같은 GPU를 쓸 때 생기는 큐 지연은 다를 수 있다. 후보를 고를 때는 생성 요청을 함께 흘려 본다.

## 추가로 확인한 체크포인트와 API

### 정해진 선택지와 기준을 요청마다 받는 결정 모델

| 후보 | 배포와 적용 판단 |
| --- | --- |
| TypeSafe Jev `1.14.0` / `1.13.0` | 호스티드 API. `Noul`은 예·아니오, `Choice`는 선택지, `Score`는 서열 척도의 확률을 반환한다. `1.14.0`을 고정해 비교한다. `1.13.0` 기반 독립 평가나 공급자별 모델 별칭을 `1.14.0` 결과로 옮겨 쓰면 버전이 섞인다. TypeSafe는 고객별 LoRA 서비스를 제공하지 않는다고 명시한다. [TypeSafe 버전과 입력](https://docs.typesafe.ai/models) · [Cloudflare 제공 버전](https://developers.cloudflare.com/ai/models/typesafe/jev/) |
| vLLM Decision 3.0 `d3-edge` / `d3-nano` / `d3-mini` / `d3-flash` | `d3-lite`와 같은 배포 계약의 크기 비교군이다. 정답 후보의 점수를 내는 readout을 사용한다. 문서의 요청 한 번과 내부 forward pass 수를 구분해야 한다. 레시피는 질문별 forward pass를 명시하므로 첫 실험에서는 질문 하나로 맞춘다. [Decision 3.0 레시피](https://recipes.vllm.ai/vllm-sr/d3-lite) · [vLLM API와 지원 모델](https://docs.vllm.ai/en/latest/models/structured_decisions_models/) |
| `LiquidAI/d1-2B` / `d1-3B` / `d1-omni-600M` | 공개 가중치. `d1-2B`는 LFM3-VL-2B 기반이며 카드에는 LFM1.0 라이선스와 `trust_remote_code`를 쓰는 Transformers 예제가 있다. 로컬 GPU 후보를 하나 더 붙인다면 `d1-2B`를 우선한다. `d1-omni-600M`은 저자가 실험 모델로 명시했다. 호스티드 d1.2·d1.2-ultra는 버전을 따로 기록한다. [d1-2B](https://huggingface.co/LiquidAI/d1-2B) · [공개 d1 모델](https://www.liquid.ai/blog/d1-open) · [d1.2](https://www.liquid.ai/blog/d1-2) |
| `Cloudflare/clef-flash` | Qwen3.5-9B 기반, Apache-2.0. 여러 질문을 한 번에 채점하는 head의 비교군이다. 가벼운 1문항 텍스트 라우터에서 GPU 비용 대비 이득이 있는지 확인하고 도구·이미지 분류로 넓힐 때 다시 비교한다. `clef-omni`도 공개됐으나 초기 텍스트 범위의 우선순위는 낮다. [Clef-Flash 모델 카드](https://huggingface.co/Cloudflare/clef-flash) · [Clef-omni](https://blog.cloudflare.com/clef-faster-cheaper-multimodal/) |
| `interfaze-ai/lev` | Qwen3.5-4B용 공개 LoRA와 결정 head. Apache-2.0, Jev 호환 `/v1/systemone`을 제공한다. 원본 Qwen의 라벨 로짓이 부족할 때 파라미터 효율 튜닝의 비교군으로 쓸 만하다. 카드의 언어 표기는 영어다. [lev 모델 카드](https://huggingface.co/interfaze-ai/lev) |
| `autotrust/AutoTrust-Decider-Mini-9B` / `openjev/openjev` | 앞 모델은 예전 `autotrust/JEV-9B` 주소가 연결되는 Apache-2.0 독립 증류 모델이다. Qwen3.5-9B에 별도 LoRA와 head를 붙였다. OpenJev는 또 다른 프로젝트이며 공개 카드가 CC BY-NC 4.0을 명시한다. 이름만 보고 TypeSafe 가중치나 상업 운영 후보로 묶지 않는다. [AutoTrust 모델 카드](https://huggingface.co/autotrust/AutoTrust-Decider-Mini-9B) · [OpenJev](https://huggingface.co/openjev/openjev) |
| `pplx-decider-flash-v1.3` / `Microsoft-Decision-1.1` | Perplexity Flash 가중치는 Apache-2.0이다. 카드에는 접근 토큰이 필요한 저장소라고 적혀 있으나 `3df8d577c17f`에서 인증 없는 HEAD 요청에 두 가중치 shard와 readout이 모두 `200`을 반환했다. GPU 비교 단계에서 내려받기와 실행을 확인한다. Microsoft-Decision-1.1은 Foundry에서 배포하는 외부 API 비교군이다. [Perplexity 모델 카드](https://huggingface.co/perplexity-ai/pplx-decider-flash-v1.3) · [Microsoft 배포 문서](https://learn.microsoft.com/en-us/azure/foundry/foundry-models/how-to/use-foundry-models-microsoft-decision) |
| `knowledgator/gliclass-multilang-edge` | 임의 라벨을 입력받는 Apache-2.0 인코더. 분류 정의를 자주 바꿀 때 Laya와 비교할 대안이다. 모델 카드의 직접 학습 언어 20개에 한국어가 빠져 있어 첫 한국어 후보는 Laya로 잡는다. [GLiClass 모델 카드](https://huggingface.co/knowledgator/gliclass-multilang-edge) |

### 라우팅용 분류기와 임베딩 후보

| 후보 | 얻는 값과 적용 판단 |
| --- | --- |
| `routellm/bert_gpt4_augmented`, `routellm/causal_llm_gpt4_augmented` | 학습된 선호 기반 라우터다. BERT와 8B causal 체크포인트가 각각 공개돼 있다. 원래 모델 쌍의 임계값을 재사용하지 않고 새 쌍에서 보정한다. `mf`·`sw_ranking`을 재현할 때는 원본 코드가 사용하는 외부 임베딩 의존성도 비용에 넣는다. 로컬 임베딩을 쓰려면 임베딩 공간에 맞게 다시 적합해야 한다. [공개 체크포인트](https://huggingface.co/routellm/models) · [공식 라우터 코드](https://github.com/lm-sys/RouteLLM/blob/main/routellm/routers/routers.py) |
| NadirClaw `wide_deep_asym_v3` / vLLM Complexity Signal | NadirClaw 카드에는 `simple / medium / complex` 사전 분류기와 PolyForm Noncommercial이 명시돼 있다. vLLM의 문서화된 복잡도 신호는 쉬운·어려운 예시와 임베딩 유사도를 비교한다. multi-head mmBERT를 복잡도 신호에 쓰자는 제안 이슈는 출시 체크포인트의 근거로 쓰지 않는다. [NadirClaw 모델 카드](https://github.com/NadirRouter/NadirClaw/blob/main/MODEL_CARD.md) · [vLLM 복잡도 신호](https://vllm-sr.ai/docs/v0.3/tutorials/signal/learned/complexity/) · [mmBERT 제안](https://github.com/vllm-project/semantic-router/issues/2008) |
| `jhu-clsp/mmBERT-small` / `mmBERT-base` | 140M·307M 다국어 인코더. 기존 라우터 체크포인트와 별도로 자체 이진 분류 head를 학습하는 후보이며 가중치만으로는 Apibond의 합격 확률이 나오지 않는다. 작은 모델부터 CPU 지연과 한국어 성능을 비교한다. [mmBERT 모델 카드](https://huggingface.co/jhu-clsp/mmBERT-base) |
| `Qwen/Qwen3-Embedding-0.6B` / `BAAI/bge-m3` / `nlpai-lab/KoE5` | Qwen은 Apache-2.0, BGE-M3와 KoE5는 MIT다. E5-small이 긴 문맥 또는 한국어 업무를 잘 구분하지 못하면 고정 임베딩 + 동일 분류 head로 교체 비교한다. 현재 운영에서도 `embeddinggemma2:mp`를 쓴다면 그 벡터에 같은 분류기를 맞춰 비교한다. 저장소의 실서버 시험 기록은 당시 `/v1/embeddings`가 동작했음을 보여 준다. KoE5의 공개 한국어 성능은 검색 평가에서 나온 값이다. [Qwen3-Embedding](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B) · [BGE-M3](https://huggingface.co/BAAI/bge-m3) · [KoE5](https://huggingface.co/nlpai-lab/KoE5) · [Apibond 실서버 시험 기록](testing.md#보고서) |
| `jinaai/jina-embeddings-v3` | 기존 임베딩 모델에 작업별 LoRA를 적용하는 공개 사례다. `classification` 어댑터를 쓰는 접근을 참고한다. 배포 후보로 추가할 때 가중치 조건을 확인한다. [Jina Embeddings v3 논문](https://arxiv.org/abs/2409.10173) · [모델 카드](https://huggingface.co/jinaai/jina-embeddings-v3) |

## 로짓과 임베딩을 어떻게 튜닝할지

| 방식 | 바꾸는 부분 | Apibond 실험 |
| --- | --- | --- |
| 원본 LLM의 라벨 토큰 로짓 | 가중치를 고정한다. 같은 템플릿으로 상태와 기준을 넣은 뒤 응답이 시작되는 위치에서 `A`·`B`에 대응하는 토큰 로짓을 읽는다. | 토크나이저로 두 라벨이 정확히 한 토큰인지 실제 접두사까지 넣어 확인한다. Thinking을 끄고 샘플링 전 전체 로짓에서 지정 인덱스를 읽는다. 다중 토큰 라벨을 시험할 때는 각 라벨 전체의 조건부 로그확률을 구한다. 첫 토큰만 읽거나 채팅 API에 확률을 말로 쓰게 하는 방법은 별도 비교군이다. [문맥 보정 연구](https://proceedings.mlr.press/v139/zhao21c.html) · [RouteLLM causal 분류 코드](https://github.com/lm-sys/RouteLLM/blob/main/routellm/routers/causal_llm/model.py) |
| 로짓 후처리와 확률 보정 | 가중치를 고정하고 문맥 편향, 라벨 prior 또는 점수 척도를 보정한다. | 로짓 차이 `z = logit(A) - logit(B)`에 검증 세트에서 맞춘 `sigmoid(a*z+b)`를 적용해 원본과 비교한다. `a > 0`인 보정은 순위를 바꾸지 않는다. 성능 향상은 고정 임계값의 오판율과 Brier·NLL로 확인한다. 라벨 빈도 보정은 학습 분포와 운영 분포의 차이를 따로 가정하므로 자동으로 섞지 않는다. [Temperature scaling](https://proceedings.mlr.press/v70/guo17a.html) · [Logit adjustment](https://arxiv.org/abs/2007.07314) |
| 고정 backbone + 분류 head 또는 LoRA | 먼저 마지막 위치나 pooled hidden state 위의 선형 head만 학습한다. 다음 실험에서 LoRA로 backbone 일부와 head를 함께 맞춘다. | `Qwen3.5-0.8B` 원본→선형 head→LoRA와 `mmBERT-small` head를 동일 라벨로 비교한다. 필요할 때 `4B`를 추가한다. 학습·서빙 템플릿과 입력 절단이 같아야 한다. 결정 모델의 후보 토큰 readout과 고정 head는 각각 동적 기준 변경과 고정 업무의 비교군이다. [LoRA](https://arxiv.org/abs/2106.09685) · [동일 backbone의 head 비교 연구](https://arxiv.org/abs/2611.15592) |
| 고정 임베딩 + 분류기 | 임베딩 가중치를 고정한다. 로지스틱 회귀나 후보별 이전 합격률을 활용하는 최근접 이웃만 맞춘다. | 같은 임베딩으로 prototype·k-NN·로지스틱 회귀를 비교한다. 기준 모델만 통과한 실제 실패 사례를 이웃 후보에 넣는다. 업무 분야가 가깝더라도 같은 두 모델의 결과 차이가 나는지 확인한다. [Past Performance Retrieval](https://aclanthology.org/2026.eacl-srw.22/) · [E5 기술 보고서](https://arxiv.org/abs/2402.05672) |
| 임베딩 자체를 대조학습으로 튜닝 | SetFit 방식으로 먼저 문장 표현을 작업 라벨에 맞춰 학습한 뒤 분류 head를 학습한다. 인코더 LoRA도 비교할 수 있다. | 비슷한 주제와 길이인데 저비용 모델 합격 여부가 다른 문서 쌍을 구분하기 어려운 반례 쌍으로 고른다. 같은 템플릿·대화가 서로 다른 분할에 들어가면 점수가 부풀므로, 데이터 분할을 마친 뒤 학습 쌍을 만든다. 라벨 수를 늘리며 고정 임베딩보다 이득이 생기는 구간을 찾는다. [SetFit](https://arxiv.org/abs/2209.11055) · [Jina의 작업별 LoRA](https://arxiv.org/abs/2409.10173) |

라벨 로짓의 `softmax(A,B)`는 두 선택지만 놓고 본 상대 점수다. 모델에서 받은 확률이나 `unknown` 선택지를 저비용 모델의 실제 합격 확률로 쓰려면 평가 표본에 맞춰 보정해야 한다. Jev, d3-lite, Laya에 주는 질문에는 요청, 저비용 모델의 모델 카드에서 확인한 지원 범위, 업무 합격 기준을 담는다. 생성 답변은 주지 않는다. 사용자 입력을 인용할 데이터와 질문의 판정 문구를 분리한다. 평가에서 일반적인 난도 판정과 실제 후보·기준을 명시한 판정의 차이를 함께 본다.

## 공개 평가에서 적용할 결과

- Jev 1.13 연구는 37개 데이터셋에서 같은 템플릿으로 시험했다. 선택 확률의 유용성을 보고했지만 자원이 제한된 언어, 세밀한 라벨, 서열 평가에서 성능이 떨어졌다. 이진 판단은 임계값 조정이 필요했다. 별도의 결정 게이트 연구에서는 라벨이 있는 데이터셋 대부분에서 fine-tuned DeBERTa가 가장 높은 관측 정확도를 냈으며, 라벨 없는 일부 작업에서는 Jev의 장점이 남았다. 두 연구의 모델 버전과 과제가 다르므로 Apibond 대조 실험에서만 최종 순위를 매긴다. [Jev 독립 평가](https://arxiv.org/abs/2609.37647) · [결정 게이트 비교](https://arxiv.org/abs/2610.00346)
- XDecideBench에서는 영어에서 선택한 임계값을 다른 언어에 옮기자 같은 오류 한도를 지키지 못한 사례가 있었다. 한국어, 영어, 혼합 언어에서 합격 확률의 보정과 저비용 배정 시 실패율을 각각 잰다. 후보 순서 교환, 라벨 글자 교환, 기준 문장의 바꿔 쓰기도 시험한다. [XDecideBench](https://arxiv.org/abs/2611.01370)
- 같은 학습 조건으로 결정 모델 head를 비교한 연구에서는 Qwen3-0.6B의 head별 정확도 차이가 작았다. 큰 backbone의 이득은 특히 새 데이터 출처에서 더 컸다. 연구의 훈련 출처가 영어 중심이므로 한국어는 별도다. Apibond에서는 간단한 head를 먼저 맞추고 같은 backbone에서 LoRA의 추가 이득을 따로 잰다. [Small Heads, Strong Decisions](https://arxiv.org/abs/2611.15592)

## 비교 결과로 구현 후보 고르기

1. **모델 아티팩트 확인.** 우선 후보의 `model_id`, 커밋 SHA, 토크나이저, 라이선스, head·보정 파일, 실행기 버전을 잠근다. 해당 버전에서 요청 1문항의 값·확률·미지원 입력 동작을 확인한다. 호스티드 모델에는 제조사가 제공하는 고정 버전을 쓴다. 접근이 필요한 가중치나 런타임 제약은 결과표에 기입한다.
2. **블라인드 비교.** 기존 [라우팅 계획](model-routing-plan.md)의 승인 표본을 두 생성 모델 모두로 실행한다. `low_pass`, `baseline_pass`를 따로 기록한다. `P(low_pass)`를 품질 기준에 쓴다. 저비용 모델만 실패한 경우는 하향 오판으로 집계한다. 둘 다 실패한 경우는 일반 실패율에도 들어간다. 고정 모델, 규칙, 원본 로짓, Jev, d3-lite, Laya, 사전학습 라우터, E5 분류기에 같은 요청과 형식별 제한을 준다. 학습 계열은 같은 데이터 분할에서 라벨 수를 바꿔 보고, 최종 시험은 고른 모델과 임계값으로 한 번 돌린다.
3. **입력과 비용 비교.** 마지막 사용자 메시지만 사용한 입력과 이전 문맥을 정한 길이만큼 붙인 입력을 비교한다. 절단된 긴 입력은 별도로 집계한다. 분류 p50·p95·p99, 모델 준비 시간, CPU/RAM 또는 GPU/VRAM, 동시성별 처리량을 잰다. 분류기와 생성 모델을 같은 장비에서 실행하며 TTFT를 측정한다. 분류기 장애나 시간 초과는 `unknown`으로 기록하며 오판과 구분한다. API 요금과 로컬 연산 비용을 생성 비용에 합산한다.
4. **운영 모델 선정.** 한국어와 주요 업무에서 업무 성공률 한도를 지킨 후보 중 성공 건당 총비용과 지연을 비교한다. 위험-배정률 곡선은 저비용 배정을 늘릴 때 늘어나는 실패를 보여 준다. Brier·NLL과 언어별 신뢰도 표는 확률이 잘 맞는지 확인하는 데 쓴다. 로컬 CPU 후보가 기준을 충족하면 CPU 경로를 우선한다. GPU나 호스티드 후보는 생성 서버 부하와 외부 전송 범위를 포함해 비교한다. 어떤 후보도 고정 모델보다 운영상 이득을 보이지 않으면 shadow에 머문다.

## Rust에 붙이는 순서

- **첫 비교는 오프라인에서 실행한다.** PyTorch, ONNX Runtime, vLLM, Jev API를 공통 입력과 결과 레코드로 맞춘다. 런타임 종속성이 Rust 게이트웨이 도입을 앞지르지 않게 한다. 공개 모델 평가는 고정 샘플과 버전으로 반복하고 운영 입력 연결은 후보를 좁힌 뒤 한다.
- **게이트웨이에는 분류 결과만 공통 계약으로 둔다.** 로컬 CPU 후보는 전용 실행 풀에서 평가한다. GPU 후보는 같은 망의 분류 엔드포인트로 연결해 `CallHead`에 보정한 점수, 결과 상태, 후보 쌍·정책 버전을 보낸다. 점수 범위 이탈, 큐 포화, 제한 시간 초과는 `unknown`으로 처리한다. 워커가 기존 세션과 API 호환성, 배정 모드, 용량을 적용한다. 분류 API가 생성 호출의 `auto` 경로를 다시 호출하면 재귀가 생기므로 분류 엔드포인트는 별도 주소 또는 고정 경로를 쓴다.
- **후보 모델이 정해지면 실행 방식을 고른다.** CPU ONNX의 경우 로컬 서비스와 Rust 바인딩 `ort`를 같은 머신에서 비교한다. GPU 결정 모델은 vLLM 모델별 지원 경로를 쓴다. vLLM의 `/v1/systemone`과 `/v1/decisions`는 지원 입력, 옵션, 호출당 처리 방식이 다를 수 있으므로 모델별 인수 시험이 필요하다. 어떤 방식을 고르든 `off`, `shadow`, `enforce` 및 기존 워커의 백엔드 선택 계약은 공통으로 검증한다. [Rust ort](https://docs.rs/ort/latest/ort/) · [vLLM 결정 모델 호환성](https://docs.vllm.ai/en/latest/models/structured_decisions_models/)
