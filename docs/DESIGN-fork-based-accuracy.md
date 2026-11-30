# repo-atlas 정확도 개선 설계와 포크 활용 계획

기준일은 2026-11-30, 제품 기준 커밋은 `ea58db0`이다. 적용 순서는 **CI에서 실패 테스트 생략 방지 → 실제 실행 경로 설명 → 불필요한 실행 축소**다. 첫 적용 범위는 repo-atlas 루트 Rust 워크스페이스, RTT의 검증된 Rust 구성, repo-atlas CLI가 띄우는 C/C++ 파싱 워커다. 실제 제품 변경과 경쟁 도구의 실행 비교는 다음 구현 단계다.

## 100%의 판정 단위

| 사용자가 묻는 질문 | 합격 기준 |
|---|---|
| 이 변경에서 실패할 테스트를 생략했는가? | 동일 환경에서 기준 커밋은 통과하고 변경 커밋은 재현 가능하게 실패한 테스트 집합을 F, 생성된 명령이 실제로 실행 대상으로 열거한 안정 ID 집합을 S라 한다. **F가 비어 있지 않은 평가군에서 재현율 100%, 즉 F ∖ S가 공집합**이어야 한다. 실패가 없는 표본은 분모에서 따로 보고한다. 실패를 일으킨 변경 하나라도 놓쳤는지도 별도 집계한다. |
| 이 명령이 그 함수를 실제로 실행했는가? | 고정된 입력·플랫폼에서 관측한 필수 경로를 모두 설명한다. 음성 대조에서 불가능하다고 확인한 경로의 ‘실행 확인’ 표시는 0건이어야 한다. 가능한 정적 경로, 그 실행에서 관측된 경로, 해석이 끊긴 위치를 구분한다. |
| 얼마나 정밀하게 줄였는가? | 모든 테스트를 실행해도 재현율은 100%가 된다. 독립 음성 대조군에서 잘못 선택한 테스트 수, 타깃 확대율, 전수 실행률, 색인 비용을 포함한 CI 시간 절감을 함께 제시한다. 선택된 테스트의 통과는 오선택의 증거가 아니다. |

이 수치는 명시한 평가군과 구성에만 적용한다. 임의의 플러그인, 생성 코드, 외부 파일·서비스까지 사용하는 미래 프로그램의 모든 실행에 대해 정확도 100%를 보증할 수 없다. 그런 경우에도 해당 CI 작업의 전체 실행으로 되돌아갈 수 있어야 한다. [자기 분석 반례](../../self-atlas-2026-11-30/overview.html) · [기존 결정 정책 설계](DESIGN-trustworthy-impact-analysis.md)

## 포크별 역할과 기준 소스

GitHub API로 아래 여섯 포크의 소유자, 부모, 기본 브랜치의 커밋 일치를 확인했다. testtrim은 공식 GitHub 미러를 포크했고 Codeberg 원본 HEAD도 동일했다. Teamscale은 공개된 공식 업로더를 대상으로 했다. 비교는 표의 커밋으로 고정한다. 소스 재사용 후보인 MIT·Apache 파일은 실제 도입 시 파일별 라이선스와 고지를 확인한다. GitNexus와 testtrim은 이번 설계에서 코드 편입 대상에서 제외한다. [testtrim 원본](https://codeberg.org/testtrim/testtrim) · [Teamscale의 테스트별 커버리지 수집](https://docs.teamscale.com/howto/providing-testwise-coverage/)

| 포크 | 확인한 원본 소스 | 확인한 라이선스 | 설계에서의 역할 |
|---|---|---|---|
| [cqs](https://github.com/Shinick-Han/cqs) | [jamie8johnson/cqs · bcbdc4e2](https://github.com/jamie8johnson/cqs/blob/bcbdc4e23c473b098f87077ac96abde9bede727b/src/impact/diff.rs) | MIT | Git diff의 변경 구간을 함수에 매핑하고 호출자를 역추적한다. 테스트 검색은 깊이 제한을 둔다. 같은 변경에 대한 후보 테스트와 근거 경로를 비교하고, 탐색이 잘린 사례는 별도로 모은다. |
| [impact-analyzer](https://github.com/Shinick-Han/impact-analyzer) | [nano-harness/impact-analyzer · c24e4d82](https://github.com/nano-harness/impact-analyzer/blob/c24e4d8299d898c7cca9c241ea8322355d1e2e35/internal/analysis/impact_test.go) | MIT | 순환·다이아몬드 호출, 깊이 제한, 진입점에서 탐색 중지에 대한 독립 테스트가 있다. 이 구조를 Rust·C++ 소형 예제로 재현한다. Rust import·다형성 미지원은 후보 간 차이를 보는 대조군으로 쓴다. |
| [GitNexus](https://github.com/Shinick-Han/GitNexus) | [abhigyanpatwari/GitNexus · fbb2baf6](https://github.com/abhigyanpatwari/GitNexus/blob/fbb2baf67ca10631799bf22329238d6481752382/gitnexus/src/core/ingestion/process-processor.ts) | PolyForm Noncommercial 1.0.0 | 흐름 전체가 빠진 경우와 최대 깊이에서 일부만 표시한 경우를 구분한다. 지도에 누락 범위를 노출하는 동작을 비교한다. 여기서 process는 그래프상의 실행 흐름이다. OS 자식 프로세스는 별도로 계측한다. 제품 코드는 독립 구현한다. |
| [testtrim](https://github.com/Shinick-Han/testtrim) | [testtrim/testtrim · c5128b2e](https://github.com/testtrim/testtrim/blob/c5128b2e4b348a9571dc18bc7d615c75eb4280e1/testtrim-cli/src/platform/rust.rs) | Rust 분석 파일 GPL-3.0-or-later | Rust 코드에서 include 계열 매크로를 검출하고 해석 불가 경로를 보고한다. 격리된 비교 실행으로 파일 관계와 선택 결과를 대조한다. repo-atlas는 자체 Rust 구문 분석기와 Cargo 빌드 근거를 사용한다. |
| [rustyrts](https://github.com/Shinick-Han/rustyrts) | [tum-i4/rustyrts · 5f09a134](https://github.com/tum-i4/rustyrts/blob/5f09a1346a71bb8470ca5eadb5a14eec6d980fbd/rust-toolchain.toml) | Apache-2.0 | 모듈 단위·함수 단위 정적·동적 선택을 실제 실패 테스트와 비교한 선례다. 포크의 고정 툴체인은 nightly-2023-12-28이다. 전용 예제에서 작동을 확인하고 현재 워크스페이스와 호환되는 범위에서만 비교한다. |
| [teamscale-upload](https://github.com/Shinick-Han/teamscale-upload) | [cqse/teamscale-upload · 6975445b](https://github.com/cqse/teamscale-upload/blob/6975445b0f74d142b19b16df34bbc1136f6d8aa2/src/main/java/com/teamscale/upload/report/testwise_coverage/TestwiseCoverageReport.java) | Apache-2.0 | 공개 업로더의 테스트별 보고서 버전과 테스트 식별·시간·결과 형식을 참고한다. 외부 계측 자료를 받는 선택적 어댑터를 설계한다. 상용 서버의 선택 알고리즘은 이 포크에 포함되지 않는다. |

여러 도구의 일치 여부는 조사 순서를 정하는 데만 쓴다. 같은 누락을 공유할 수 있기 때문이다. 최종 판정 근거는 실제 실패 테스트, 빌드 입력, 독립 실행 계측이다. 평가할 수 없는 언어·툴체인·기능은 미측정으로 남긴다. [RustyRTS 실험 설계](https://portal.fis.tum.de/en/publications/rustyrts-regression-test-selection-for-rust/)

## 제품 구조

1. **변경의 양쪽과 실행 조건을 고정한다.** 기준·변경 커밋마다 저장소 상대 경로, 타깃·feature·플랫폼, 테스트 실행기와 전체 테스트 ID 목록, 인덱서 버전, 증거 수집 성공 여부를 저장한다. 삭제·이름 변경은 기준 커밋의 소비자에서도 역추적한다. 테스트가 늘거나 바이너리 사이에서 이동하면 변경 커밋에서 실제로 열거된 ID와 맞춘다. 컴파일 실패·테스트 발견 실패·실행 중단은 분석 불가로 반환하고 CI 실패를 숨기지 않는다.
2. **함수 밖 의존성을 기존 모델에 붙인다.** `Test.deps`와 `entryCtx`에 이어 파일 입력, 빌드 타깃, 프로세스 실행을 버전 있는 관계로 표현한다. 각 관계에 소비자·대상 ID, 소스 위치, 정적 추론 또는 실행 관측, 적용 조건을 기록한다. 자료가 없는 예전 스냅샷은 미수집 상태로 읽는다. Rust 리터럴 include를 정밀 해석하고 Cargo dep-info로 테스트 바이너리 단위 상한을 확보한다. C++ 헤더는 기존 번역 단위 입력을 재사용한다. 런타임 파일 읽기·생성 경로·외부 서비스는 알려진 빌드 입력과 별도로 취급한다. [데이터 모델](../crates/atlas-model/src/schema.rs) · [테스트 의존성 추출](../crates/atlas-extract/src/test_deps.rs) · [Cargo dep-info](https://doc.rust-lang.org/cargo/reference/build-cache.html#dep-info-files)
3. **프로세스 경계를 실제 실행 지점까지 잇는다.** 기존 Cargo 바이너리·argv 해석을 제품 함수로 확장한다. `current_exe()`에서 만든 명령이 팩토리·콜백을 거쳐 `spawn/status/output`에 도달했을 때 자식 커맨드와 연결한다. 실행되지 않은 명령 생성, 작업 수, 캐시 적중 여부도 대조한다. 증거에는 바이너리와 인자, 테스트 ID, 관측 시 부모·자식 프로세스 관계를 남긴다. 입력이 불명확하면 후보 커맨드 집합을 보존하고, 해당 조건에서의 실제 실행 여부는 미확인으로 표시한다. [기존 프로세스 해석기](../crates/atlas-extract/src/process_test.rs) · [워커 실행부](../crates/atlas-cpp/src/lib.rs)
4. **‘모름’을 실행 결정에 전달한다.** 탐색 상한, 미해결 디스패치, 불일치한 빌드 조건, 색인 실패, 미분류 파일에는 원인과 영향 가능 범위를 붙인다. 각 변경에 대해 알려진 경로와 해석이 끊긴 범위를 함께 역추적한다. 생략 근거가 부족하면 테스트 바이너리 → 패키지와 역의존 패키지 → 해당 CI 작업 전체로 넓힌다. 테스트 이유가 없으면 곧바로 `skipped`에 넣는 현재 분기를 바꾼다. **증거를 지웠을 때 실행 집합이 작아지면 회귀**로 판정한다. 독립적으로 입증한 범위 밖의 테스트는 생략할 수 있다. [현재 선택 분기와 실행 명령 생성](../crates/atlas-engine/src/diff.rs)
5. **한 결정으로 지도와 실행 명령을 만든다.** CLI·WASM·TUI·오프라인 HTML이 같은 커밋과 조건에 대해 같은 선택 이유, 범위 확대 이유, 미해결 위치를 보여 주게 한다. CI는 nextest·CTest가 최종 명령으로 실제 열거하는 테스트를 기대 집합과 대조한다. 실행기가 필요한 범위를 표현할 수 없으면 해당 작업 전체로 넓힌다. 언어 간 경로·별도 워크스페이스가 현재 CI 작업 밖이면 담당 작업을 명시한다.
6. **정밀도 개선은 확대 사유별로 한다.** 우선 빈도가 높고 CI 시간이 큰 확대 사유를 고른다. 다단계 상수 사용은 상수를 읽는 함수에서 기존 역방향 그래프로 전파한다. Serde는 타입 전체의 변경과 필드·기본값 변경을 구분하고, 필드 존재를 입증한 입력에서만 후보를 줄인다. 이전 실행에서 관측되지 않은 관계를 다음 실행에서 불가능한 경로로 취급하지 않는다.

## 구현 순서와 합격 실험

| 단계 | 구현·비교 | 완료 조건 |
|---|---|---|
| A. 선택 엔진과 기준 측정 | 기존 전체 CI를 계속 돌리며 현재 선택 집합·명령·시간을 저장한다. 파일, 테스트 인벤토리, 문맥 증거를 하나씩 지우는 대조군을 만든다. | 실제 실패와 생략 ID를 자동 대조한다. 정상·불완전 색인 모두에서 명령이 보고된 실행 대상을 포함한다. 정보 제거에 따라 실행 범위가 축소되는 사례 0건. |
| B1. 파일 의존성 | 자기 복제본의 `validate.rs` 진단 문자열을 바꾼다. testtrim과 비교한다. 리터럴, 보조 함수, 중첩 파일, 동명 파일, 삭제·이름 변경, dep-info만 있는 경우를 추가한다. | 기준에서 통과하고 변경 후 실패한 `every_code_has_a_case`가 최종 실행에 포함된다. 정밀 근거가 사라져도 해당 바이너리 테스트를 포함한다. 별도 파일의 음성 대조는 정밀 추적 상태에서 넓어지지 않는다. |
| B2. 명령 경로 | 같은 2개 C 번역 단위로 jobs=1/2, 캐시 적중/미적중, 명령 생성 후 실행하지 않음을 비교한다. cqs·GitNexus는 같은 입력의 지도 후보를 비교하는 데 쓴다. | 기존 jobs=2·캐시 미사용에서 관측한 자식 둘과 진입 함수를 설명한다. jobs=1 대조에서는 실행 확인 건수 0. argv를 감추면 후보 범위가 넓어지며 부모·자식 관계가 사라졌다는 사실이 표시된다. |
| B3. 간접 경로 | RTT의 과거 실패 7건에 더해 다단계 상수, Serde 필드·입력 대조, 재귀·다이아몬드·동적 디스패치 예제를 만든다. Impact의 그래프 경계 테스트와 RustyRTS의 평가 방법을 참고한다. | 기존 실패 누락 0건을 유지한다. 정적 후보와 실행 확인을 구분하며, 상태 제한에 도달한 사례는 스냅샷·CLI·뷰어에서 같은 이유로 표시된다. |
| C. 이력·플랫폼 검증 | 신규·이전 데이터, 일괄 색인·append, cold build·캐시 재사용, packed 왕복, Windows·Linux, 기본·별도 feature를 교차 검증한다. | 같은 입력과 조건에서 선택 집합·판정이 동일하다. 조건이 다르거나 오래된 스냅샷이면 재색인 또는 근거가 표시된 범위 확대가 일어난다. |
| D. 운영 적용 | 규칙 작성에 쓰지 않은 저장소와 실제 변경을 평가 전에 고정한다. CI는 한동안 추천과 전체 실행을 함께 기록한다. 전체 실행과의 대조 표본은 도구의 위험 점수와 독립적으로도 선정한다. | 공개한 구성별 고정 회귀군과 별도 평가군에서 실패 누락 0건, 필수 경로 재현 100%, 음성 대조의 잘못된 실행 확정 0건. 전수 실행률·시간 절감·실패 유발 변경 수를 함께 공개한다. 운영 중 한 번이라도 실패를 누락하면 해당 구성은 즉시 전체 실행으로 복귀한다. |

A에서 판정·증거 포맷을 확정하면 B1~B3는 병렬 진행할 수 있다. 첫 출시 단위는 **파일 의존성 증거와 생략 정책을 함께 넣어 자기 분석에서 관측한 실패 생략을 막는 것**이다. 적용을 승인할 운영 위험 한도와 최소 시간 절감 목표는 실제 CI 비용·실패 빈도로 정한다. 실패 유발 표본이 없거나 절감 효과가 확인되지 않은 구성은 추천 용도로 유지한다.

### 검증 자료의 저장 단위

변경마다 기준·변경 SHA, 도구 버전, 플랫폼과 feature, 인벤토리, 실제 전체 실행 결과, 추천·확대·생략 ID, 최종 실행기 열거 결과, 누락·오선택 사유, 시간과 계측 원본을 함께 보관한다. 비결정적 실패는 재실행 결과와 격리 사유를 남긴다. 이 자료로 수정 전후를 다시 계산하고, 같은 실패를 놓친 도구가 여러 개여도 평가 기준이 변하지 않게 한다. [자기 분석 diff](../../self-atlas-2026-11-30/mutation-diff.json) · [워커 대조 실행](../../self-atlas-2026-11-30/worker-observation.json) · [RTT 기존 선택 결과](../../rtt-causal-fix-results-2026-11-30/after-acceptance.json)
