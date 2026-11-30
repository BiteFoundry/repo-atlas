# RTT 잔여 결함의 인과 검증

repo-atlas `c53cc4b`, RTT `bb079a633703e45bee5aeedd0efa9ae8db3bf300`, Windows 기본 feature와 rust-analyzer 1.99.1을 기준으로 조사했다. 앞서 실제로 실패한 테스트 여섯 개가 빠지는 원인은 세 가지다. **비함수 항목의 변경과 사용처가 기록되지 않고, 테스트 전용 함수는 그래프에서 제외되며, 암시적 포맷터 호출은 테스트를 수집하기 전부터 빠져 있다.** 세 현상은 모두 CLI에 ‘0개 선택’으로 나타난다. [최초 재현과 여섯 번의 Cargo 실패](RCA-rtt-residual-2026-11-30.md)

## 1. 같은 RTT 변경에서 실패 테스트를 다시 선택할 수 있는가

앞선 실험의 실제 Git 커밋 쌍과 배포용 `diff`를 그대로 사용했다. 별도 checkout에서 추출기에 계측 코드를 넣고, 각 실험이 검사하는 정보만 보존한 뒤 다시 색인했다. 표의 선택 수는 각 변경에서 선택된 전체 수이며, 복구된 목록에 Cargo에서 실제 실패했던 테스트가 들어 있는지 이름으로 확인했다.

| 변경 | 원래 선택 | 진단용 개입과 관측 | 최초 손실 지점 |
|---|---:|---|---|
| `TranscriptLine.sentence`의 Serde 이름 | 0/865 | 실제 필드 선언의 해시와 테스트의 `TranscriptLine` 타입 참조를 남기니 **11개** 선택. 기존 JSON 호환 테스트 포함 | SCIP에 필드가 존재한다. `collect_defs`에서 `Kind::Field`가 함수 필터를 통과하지 못해 속성 변경이 함수 스냅샷에 들어가지 않는다. 타입 참조도 테스트의 변경 의존성으로 저장하지 않는다. |
| `DEFAULT_REVEAL_STRATEGY`의 값 | 0/865 | 상수 선언의 해시와 그 상수를 참조하는 테스트를 남기니 **1개** 선택. 실제 실패한 자막 테스트와 일치 | `Kind::Constant`는 보고용 심볼 집합에만 남고 함수 필터에서 제외된다. 테스트가 해당 심볼을 참조했다는 사실은 `testsConstOnly` 집계에만 사용된다. |
| `rtt-testkit::replay::parse_jsonl` 본문 | 0/865 | 헬퍼 분류만 `TestOnly → Graph`로 바꾸니 **3개** 선택. 줄 번호 테스트 포함 | `dev_only_pkg=true`. 원래 추출기도 테스트에서 이 헬퍼까지 도달하지만, `build_tests`는 그 아래 제품 함수만 남긴다. |
| 통합 테스트 파일의 제목 파서 본문 | 0/865 | 같은 분류 개입으로 **2개** 선택. 제목 추출 테스트 포함 | 이번에는 `integration=true`, `dev_only_pkg=false`. 다른 조건으로 같은 `TestOnly` 분기에 들어가 본문 해시와 테스트 진입점이 빠진다. |
| 직접 작성한 `SettingsCommand::fmt`의 두 분기 | 각각 0/865 | 원래 RTT 데이터의 각 실패 테스트에 실제 `fmt` 진입점 하나를 보태면 **각각 해당 테스트 1개** 선택. 별도 Rust 예제에서도 명시적 호출로 바꾸면 추출기가 스스로 연결을 생성 | 포맷터 정의와 함수 변경 해시는 정상이다. rust-analyzer가 `format!` 사용 위치에 `Debug::fmt` 참조를 내보내지 않고 추출기도 이 암시적 호출을 복원하지 않는다. |

첫 행의 11개는 타입 단위로 보수적으로 연결한 결과다. 11개 모두가 그 필드 변경으로 실패했다는 의미는 아니다. 이 실험은 누락된 정보가 무엇인지 확인하기 위해 실제 소스에 제한된 진단용 표현을 사용했다. [원본 추출기 분류 추적](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/baseline-rtt-trace.txt) · [필드 변경 전후 해시](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/item-schema-trace.txt) · [복구된 테스트별 선택 이유](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/recovery-results.json) · [진단용 패치](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/diagnostic.patch) · [다시 조회할 수 있는 히스토리 4개](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/diagnostic-histories.zip)

**변경 검출과 의존성 보존은 각각 필요했다.** 네 가지 비함수·헬퍼 사례에서 실제 히스토리의 복사본에 격리된 식별자를 두고 ‘변경으로 표시하는가’와 ‘대상 테스트가 참조하는가’를 독립적으로 바꿨다. 둘 중 하나만 켠 여덟 조건 모두 선택은 0개였다. 둘을 함께 켠 네 조건에서만 각 대상 테스트가 선택됐다. 포맷터는 원래부터 변경이 검출됐으므로 진입점 추가만으로 복구됐다. 엔진의 `changes`는 함수 ID와 본문 해시를 비교하고, `select_tests`는 변경 노드까지 도달하는 진입점을 찾는다. Git이 기록한 변경 파일 목록은 이 검색의 입력으로 전달되지 않는다. [22개 조건별 CLI 결과](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/selection-matrix.json) · [변경 비교와 테스트 선택 구현](../crates/atlas-engine/src/diff.rs) · [역할 분류와 테스트 수집 구현](../crates/atlas-extract/src/lib.rs)

**포맷터는 SCIP 인덱서와 추출기 사이에서 원인을 구분했다.** RTT 두 테스트의 원문과 SCIP occurrence를 대조하면 매크로 심볼은 존재하고, 구체 구현과 trait 메서드에 대한 참조는 모두 0개다. `reference_sites`(lib.rs 1212, 1238행)는 외부 매크로를 작업공간 함수나 trait 메서드로 해석할 수 없고, 후속 호출 복원에도 포매팅 규칙이 없다. 독립 예제에서 출력이 같은 명시적 호출과 암시적 호출을 비교하면 명시적 호출에서만 올바른 구현이 진입점이 된다. 다른 타입의 명시적 포맷터도 자기 구현에만 연결됐다. [RTT 원시 SCIP 위치](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/fmt/rtt_scip_trace.json) · [6개 대조 테스트와 변경 비교](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/fmt/result.md)

**Serde 필드 기본값도 입력 조건을 분리해 재현했다.** 이전 보고서의 기존 RTT 테스트는 JSON에 `notes_review`를 넣으므로 기본값 함수를 실행하지 않는다. 고정 RTT의 독립 복제본에 동일한 설정 객체를 쓰는 테스트 두 개를 추가했다. 한쪽에서만 해당 필드를 제거했다. 제품 함수 `default_notes_review`의 반환값만 바꾸자 필드를 생략한 테스트만 실패하고, 명시한 대조 테스트는 통과했다. 원본 CLI는 변경 함수 하나를 맞혔지만 **867개 중 0개**를 선택했다. 이 분모에는 새로 추가한 두 테스트가 포함된다. 구문 분석기는 구조체의 속성 목록 `s.attrs`에서 기본값을 읽고(syntax.rs 2957행), 추출기는 그 결과가 없는 타입을 콜백 대상에서 제외한다(serde_default.rs 333–335행). [두 테스트의 실행과 실제 커밋 비교](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/field-default-results.json) · [기본값 연결 구현](../crates/atlas-extract/src/serde_default.rs)

이 사례에서도 진단용 추출기의 기본값 대상 표에 `SettingsStatus → default_notes_review` 매핑 하나만 제공했다. 기존 Serde 호출 위치 탐색, 타입 추론, 테스트 선택 코드를 그대로 사용해 재색인하니 **0개에서 3개**로 바뀌었고 실제 실패 테스트가 복구됐다. 필드를 명시한 대조 테스트와 기존 전체 roundtrip도 함께 선택됐다. 기본값 매핑 누락은 이 개입으로 특정됐고, 실행 시 JSON 필드가 생략되는지 판단하는 문제는 별도다. [동일 커밋의 복구 결과](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/field-default-recovered-diff.json)

## 2. 선택이 지나치게 넓어지는 원인

| 실제 테스트를 실행한 결과 | 그래프 실험으로 원인을 구분한 결과 |
|---|---|
| `--version` 테스트는 인자 파서를 호출하고 자막 루프를 호출하지 않았다. 자막 조립 대조 테스트는 같은 루프에 1회 도달했다. | 자식 프로세스 실행을 `main` 진입점으로 축약해 인자별 모드가 빠진다. 간선에 조건 문구만 추가하면 잘못된 선택이 유지된다. 테스트 진입 모드와 그 모드에서 허용되는 전이를 함께 표시하면 버전 테스트가 자막 루프 선택에서 빠지고 인자 파서 변경에는 남는다. |
| Manual을 주입한 테스트에서 Manual 7회·Inline 0회, Inline을 주입한 테스트에서 Inline 2회·Manual 0회를 기록했다. 원래 CLI는 어느 구현을 바꿔도 두 테스트를 모두 선택했다. | 원인은 **두 곳**이다. 테스트가 어느 수신자를 전달했는지 진입점에서 잃고, 공통 드라이버에서 dispatch로 이어지는 문맥에도 두 구현이 함께 남는다. 진입점과 dispatch 조건 중 하나만 분리한 실험은 모두 실패했다. 둘 다 분리했을 때만 두 테스트가 실제 호출한 구현과 각각 일치했다. |

`Graph::nearest`는 간선 문맥을 사용한다. 문제는 테스트에서 공통 제네릭 드라이버로 진입할 때 구체 타입을 넘겨주지 않고, 추출기가 여러 테스트에서 관측한 타입의 합집합을 dispatch 문맥에 반영한다는 점이다. 엔진에 올바른 진입 상태와 분리된 문맥을 함께 주면 기존 검색으로 구분된다. 두 테스트에서 확인한 결론을 선택된 드라이버 테스트 104개 전체의 오탐 수로 환산할 수는 없다. [실제 실행 계측](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/routes/runtime_marker_results.json) · [진입점과 dispatch 조건을 각각 바꾼 비교](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/routes/counterfactual_results.json) · [함수별 최단 경로](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/routes/reconstruct_paths.txt)

## 3. 생성 메서드의 래퍼 처리

래퍼 내부의 직접 작성한 메서드를 놓치는 최초 분기는 `resolve_field`(derive_call.rs 513–518행)다. 제네릭 인자가 있고 내부에 작업공간 타입이 있으면 `wrapper_type`을 기록하고 반환한다. 같은 예제, 같은 SCIP, 같은 실행 파일에서 해당 분기만 바꿔 `Option<T>::clone`과 `Box<T>::default`의 내부 타입을 기존 해석기에 넘겼다. 실제 실행으로 확인한 두 메서드로의 엣지가 **0개에서 2개로 복구**됐다. `Arc` 복제와 빈 컬렉션 기본값 대조군의 엣지는 여전히 0개였다. 고정 RTT의 251개 경고에서 직접 작성한 메서드로의 누락을 발견하지 못했다는 이전 조사와 이 독립 예제의 재현 범위는 다르다. [래퍼 전후 엣지](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/recovery-results.json) · [분기 구현](../crates/atlas-extract/src/derive_call.rs)

## 4. C++와 전체 SHA 조회

- **Windows 컴파일 명령.** 같은 컴파일러·헤더·소스에서 POSIX 따옴표가 든 `command`를 미리 분리한 `arguments` 배열로만 바꾸면 함수 1개·엣지 0개에서 함수 2개·엣지 1개로 복구된다. GNU 응답 파일은 `arguments` 안에 있어도 다시 Windows 규칙으로 분해돼 누락된다. 잘못 쪼개진 include 경로가 libclang에 전달되고 `hdr.h`를 찾을 수 없다는 진단까지 이어졌다. 종료 코드 0은 그다음 단계에서 결정된다. CLI가 검증하는 atlas에는 번역 단위 오류를 담는 추출 보고서가 포함되지 않는다. [토큰·컴파일러 인자·CLI 결과](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/cpp/result.md)
- **미생성 C++ 파일.** 입력 경로에 `../`가 남고 파일이 없으면 파일시스템 정규화에 실패한 뒤 문자열 접두사 검사가 먼저 성공한다. 실제 CMake 4.4.5의 Ninja 및 Unix Makefiles 생성기로 같은 저장소 내부 파일을 별도 검사했다. 두 생성기 모두 `cfg/../src/gen.cpp`를 내보내기 전에 정규화했다. 원본 CLI는 두 경우 모두 누락 파일을 `failedUnits`에 기록했고 `skippedUnits=0`이었다. 파일을 생성하자 같은 설정에서 파싱에 성공했다. 따라서 직접 구성한 비정규 입력에서의 문제는 재현되지만, 이 두 생성기의 일반 출력에서는 무음 누락이 재현되지 않았다. [실제 CMake 설정과 CLI 결과](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/real-cmake-results.json) · [재현 스크립트](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/real_cmake.py)
- **40자리 SHA.** 같은 데이터에서 커밋 한 건의 저장 SHA만 7자리에서 Git의 실제 40자리로 바꾸자 같은 40자리 질의가 종료 코드 2에서 0으로 바뀌었다. 7자리 질의도 통과했고 두 질의 모두 동일한 431개를 선택했다. 저장 단계의 `%h`와 조회 단계의 `stored.starts_with(input)` 조합이 원인이다. [네 가지 저장·조회 조합](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/selection-matrix.json)

## 5. 히스토리에서 확인한 독립 결함

독립된 Rust workspace에서 A에 테스트가 함수 `a`를 호출하고 B에서 그 함수를 변경하게 했다. A→B는 테스트 1개를 선택했다. C에서는 같은 테스트의 호출 대상을 `b`로 바꿨다. C까지 색인한 뒤 **동일한 A→B**를 다시 조회하자 변경 함수는 여전히 `a`였지만 선택은 0개였다. `history::extend`가 마지막 스냅샷의 테스트 목록과 진입점만 저장하므로, 과거 커밋 조회에 미래의 진입점이 사용된다.

같은 C에서 두 번째 crate에 첫 crate와 이름이 같은 테스트와 고유한 이름의 테스트를 하나씩 추가했다. 두 개 모두 새 테스트지만 고유 이름 하나만 ‘신규’로 선택됐다. `test_since`와 `next`가 crate를 빼고 `t.name`만 키로 사용해 동명 테스트가 기존 테스트의 시작 시점을 물려받았다. 이번 RTT의 테스트 865개에는 중복 이름이 없어 동명 충돌을 앞의 여섯 누락 원인으로 세지 않았다. [공개 CLI 실험 및 복구 대조](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/history-results.json) · [재현 코드](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/history_probe.py) · [히스토리 저장 구현](../crates/atlas-extract/src/history.rs)

전체 히스토리를 한 번에 재색인해도 `--append`와 같은 결과가 나왔다. 데이터 복사본에서 두 번째 crate 테스트의 `since`만 C로 바로잡자 신규 둘이 선택됐지만 과거 A→B는 여전히 0개였다. A→B 당시의 첫 번째 테스트 진입점까지 복원하자 원래 선택 1개가 돌아왔다. 시작 시점 충돌과 과거 진입점 덮어쓰기는 독립된 원인이다.

## 검증 범위

StackBite의 대화형 agy 세션 3개(Gemini 4 Neon High)가 포맷터, 드라이버·CLI 실행 경로, C++를 병렬 조사했다. 복구 실험의 추출기만 임시 checkout에서 빌드했고 최종 선택은 배포용 Windows CLI로 검증했다. 고정 SCIP의 SHA-256은 `be8c15a02d16f1a767a72d6897ba27ba9b57871f2cf5af1b796ae338bc807b80`이다. 진단용 패치의 역할 승격, 타입 단위 의존성, 특정 필드 콜백 주입은 각각 원인을 분리하는 실험이다. 배포 구현의 정밀도와 다른 플랫폼·feature 조합의 정확도는 별도의 검증 대상이다. [선택 실험 코드](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/selection_matrix.py) · [추출 결과 대조 코드](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/check_recovery.py) · [드라이버 상세 조사](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/routes/result.md)
