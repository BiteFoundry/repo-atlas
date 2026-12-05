# v0.2.0 구조도 잔여 결함 RCA

대상은 Windows x64 배포판 `v0.2.0`과 같은 소스 커밋 `4bbb332`, Rust 1.99.1, 고정 RTT `bb079a6`이다. 앞선 구조도 감사의 재현 예제에 실행 여부·호출 순서·수신 타입·Cargo 타깃을 바꾸는 대조군을 추가했다. 별도 체크아웃에서 참조 수집 직후와 엣지 병합 직전에 추적 로그를 남겼다. 진단용 변경을 끈 조건에서 Rust 참조와 혼합 호출 예제의 엣지는 배포판과 동일했다. 아래 결과와 실행 기록은 로컬 감사 디렉터리에 있다. [최초 감사](../../structure-audit-v0.2.0-1796015945099/REPORT.md) · [대조 결과](../../structure-rca-v0.2.0-1796016830624/causes.json) · [진단 패치](../../structure-rca-v0.2.0-1796016830624/instrumentation.patch) · [판정 스크립트](../../structure-rca-v0.2.0-1796016830624/verify-causes.py)

## 1. Rust에서 주소와 호출을 구별하지 못한다

`reference_sites`는 함수 안의 SCIP 참조를 그 위치를 감싸는 함수에 귀속한다. 대상이 해석되면 spawn 범위 여부로 종류를 정하고 일반 참조에는 `inferred=false`를 준다. 여기서 함수 값을 가져온 지점과 그 값을 호출하는 지점을 구분하지 않는다. 실제로 주소만 읽은 `merely_named`도, 나중에 간접 호출되는 `invoked`도 참조 위치에서는 `call_head=false`였다. 클로저 안의 `dormant_body()`는 실제 호출식이어서 `call_head=true`지만 바깥 함수가 클로저를 실행한다는 근거가 없다. 주소를 실제 호출하고 클로저도 실행하도록 바꾸자 두 함수의 출력이 새로 찍혔지만 **모든 엣지 레코드는 그대로였다**. [수집 코드](../crates/atlas-extract/src/lib.rs#L1316) · [참조별 계측](../../structure-rca-v0.2.0-1796016830624/trace-rust.log) · [실행을 켠 소스](../../structure-rca-v0.2.0-1796016830624/activate/src/main.rs) · [실행 로그](../../structure-rca-v0.2.0-1796016830624/activated-runtime.log)

회귀 판정에는 주소만 보관, 생성만 한 클로저, 직접 호출, 함수 포인터를 통한 호출, 즉시 실행한 클로저, 실제 콜백을 각각 넣는다. 호출식의 이름 위치만 통과시키면 간접 호출 양성도 함께 잃는다.

## 2. 동기 호출과 스레드 실행은 병합 직전에 모두 살아 있다

`both → target`에는 병합 직전 `call, spawn` 두 지점이 있었고, 순서를 바꾼 `reversed → target`에는 `spawn, call`이 있었다. `build_edges`는 같은 호출자 안에서 대상 하나당 최초 지점을 보관하고 후속 지점은 공통 조건 계산에만 반영한다. 종류·근거·추론 여부의 대표값을 최초 지점에서 읽기 때문에 문장 순서가 표시 결과를 결정한다. 두 종류를 직접 넣은 JSON은 배포판의 `validate`와 `pack`을 모두 통과했다. 두 종류의 동시 렌더링과 히스토리 왕복은 별도 인수 시험으로 남는다. [병합 구현](../crates/atlas-extract/src/lib.rs#L1658) · [병합 입력](../../structure-rca-v0.2.0-1796016830624/trace-mixed.log) · [검증 입력](../../structure-rca-v0.2.0-1796016830624/multi-edge.json) · [패킹 로그](../../structure-rca-v0.2.0-1796016830624/multi-pack.log)

## 3. Rust 소멸은 최외곽 소유 타입에서 추적이 끝난다

세 함수의 rustc MIR에 모두 `drop(_1)`이 있다. 지역 변수의 타입은 각각 `Guard`, `Envelope`, `Vec<Guard>`다. 추출기는 살아 있는 소멸 지점의 타입을 구하고 그 타입에 해당하는 워크스페이스의 `Drop` 구현 하나를 조회한다. 필드와 원소의 소멸로 내려가는 단계가 없다. `Envelope`에 자체 `Drop`을 추가하니 `owns_envelope → Envelope::drop`은 새로 생겼고 내부 `Guard::drop`으로의 경로는 여전히 끊겼다. 수정의 판정 단위는 정리 경로의 도달성이다. 중간 정리 단계를 어떻게 표현할지 정하고, 빈 컨테이너·소유권 이전·`ManuallyDrop`에서도 원소 소멸을 무조건 표시하지 않는지 확인해야 한다. [타입별 구현 조회](../crates/atlas-extract/src/implicit_drop.rs#L1799) · [살아 있는 소멸 지점 처리](../crates/atlas-extract/src/implicit_drop.rs#L1995) · [rustc MIR](../../structure-rca-v0.2.0-1796016830624/rca_truth.mir) · [바깥 소멸자 추가 결과](../../structure-rca-v0.2.0-1796016830624/outer-hook.json)

## 4. C++ 자동 소멸은 추출기가 수집하는 호출식에 없다

같은 번역 단위를 libclang C API로 직접 순회했다. 스택의 `Guard`를 소유하는 `owned()`의 호출식은 생성자와 `puts`뿐이다. 같은 소스를 컴파일한 LLVM IR에는 정상 종료와 예외 정리 경로의 `~Guard` 호출이 있다. 명시적으로 `p->~Guard()`를 호출하는 별도 함수를 넣으면 libclang 호출식에도, 배포판 그래프에도 소멸자가 나타난다. 소멸자 함수의 식별은 작동한다. 누락 위치는 호출식 위주로 지점을 수집하면서 스코프 종료 정리를 보충하지 않는 단계다. 수명 분석 도입 시 차용 객체, 임시 객체, 생성 실패와 중복 연결을 대조해야 한다. [호출식 수집](../crates/atlas-cpp/src/parse.rs#L695) · [libclang 커서](../../structure-rca-v0.2.0-1796016830624/cpp-cursors.json) · [LLVM IR](../../structure-rca-v0.2.0-1796016830624/cpp.ll) · [명시적 호출 대조군](../../structure-rca-v0.2.0-1796016830624/cpp-control.json)

## 5. 워커 팩터리는 일반 함수의 반환 경계에서 출처를 잃는다

기존 양성 예제에서 `execute(&plan)`을 `execute(identity_plan(&plan))`으로 바꿨다. 인자를 그대로 반환하는 함수의 SCIP 심볼은 정상 해석됐고, 자식 프로세스 두 개도 실행됐다. `self_exec::eval_shape`의 `Shape::CallPath`가 이 함수를 지원하는 래퍼로 인식하지 않아 빈 값 집합을 반환했다. 그다음 실행 지점에서 팩터리와 서브커맨드 사이를 증명할 근거가 사라진다. 앞선 실험에서 서로 다른 호출의 반환값을 함수별로 한데 모으면 사용하지 않은 팩터리가 다른 호출로 샜다. 수정은 반환값을 **해당 호출의 실제 인자**와 대응시키는 범위부터 검사한다. [반환식 평가](../crates/atlas-extract/src/self_exec.rs#L315) · [심볼 추적](../../structure-rca-v0.2.0-1796016830624/trace-factory.log) · [직접 전달](../../structure-audit-v0.2.0-1796015945099/factory-control.json) · [헬퍼 경유](../../structure-audit-v0.2.0-1796015945099/factory.json) · [서로 다른 호출을 섞었을 때의 반례](../../structural-work-2026-11-30/worker-counterexample-initial.json)

## 6. C++ 템플릿에서 구체 수신 타입을 호출 지점과 연결하지 않는다

`handle(Alpha&)` 특수화의 LLVM IR에는 `Alpha::process` 호출이 있다. 원형 템플릿 본문을 걸으면 libclang의 해당 호출식에 피호출자 참조가 없고, 추출기는 수신 타입이 템플릿 매개변수이면 `Dependent::TypeParam`을 반환해 미해결로 집계한다. 호출 대상의 특수화도 `origin`에서 원형으로 정규화한다. 수신자를 구체적인 `Alpha&`로 적은 함수에서는 같은 호출식이 올바르게 해석됐다. 실체화된 타입별로 연결할 때는 같은 이름의 `Beta::process`가 섞이지 않는지, 두 타입이 실제로 모두 쓰일 때 호출자의 문맥이 보존되는지를 검사한다. [특수화 정규화](../crates/atlas-cpp/src/parse.rs#L545) · [타입 매개변수 처리](../crates/atlas-cpp/src/parse.rs#L915) · [커서 대조](../../structure-rca-v0.2.0-1796016830624/cpp-cursors.json) · [구체 타입 그래프](../../structure-rca-v0.2.0-1796016830624/cpp-control.json)

## 7. 조건은 AST 수집 후 한 개로 축소된다

`if a { if b { target(); } }`의 호출 위치에서 계측한 후보는 `[a]`, `[b]` 두 개였다. `cond_at`은 범위 시작 위치가 가장 늦은 후보 하나만 선택한다. 단일 호출 지점에서 벌써 바깥 조건이 사라지므로 여러 지점의 공통 조건 병합만 고쳐도 복원되지 않는다. 이는 현재 문서화된 ‘가장 안쪽 라벨’의 표현 한계다. 전체 가드를 표시하려면 지점별 조건의 결합을 먼저 만들고, 여러 지점을 합칠 때 공통 조건을 별도로 계산해야 한다. `else` 및 `match` 가드가 있는 대조군도 필요하다. [조건 수집](../crates/atlas-extract/src/syntax.rs#L3188) · [후보 선택](../crates/atlas-extract/src/lib.rs#L2766) · [조건 후보 로그](../../structure-rca-v0.2.0-1796016830624/trace-rust.log)

## 8. RTT의 자기 재귀는 대상 해석 직후에 제외된다

고정 RTT를 같은 옵션으로 다시 색인하되 진단 빌드에서 `reference_sites`의 `to != from` 조건 하나만 해제했다. 기존 **4,801쌍의 레코드가 모두 동일**했고 자기 연결 **4개**가 추가됐다. 직접 호출 목록에서 빠졌던 `search_rec`, `walk_element`, `extract_status_name_from_value`와, 중첩 함수 `check`가 `children.iter().any(check)`에 자신을 넘기는 콜백 재귀다. 마지막 것은 최초 직접 호출 분모 밖이었다. 같은 진단 빌드는 **자기 주소만 저장하는 함수에도 거짓 재귀를 추가했다**. 따라서 필터를 무조건 제거하는 수정은 부적절하다. 1번의 실행 근거 판정과 같이 다뤄야 한다. [필터](../crates/atlas-extract/src/lib.rs#L1330) · [RTT 전후 차이](../../structure-rca-v0.2.0-1796016830624/causes.json) · [실제 콜백 위치](../../accuracy-remeasurement-1796006897784/rtt-bb079a6/crates/rtt-captions/src/mic_menu.rs#L282) · [주소만 보관하는 음성 대조](../../structure-rca-v0.2.0-1796016830624/self-address-on.log)

## Cargo 예제 범위와 미측정 항목

RTT 예제 3개의 함수 14개가 빠지는 이유는 소스 선택 정책이다. 예제 문서는 제품 그래프 수집에서 건너뛰고, 예제에서 제품 함수로 향하는 루트는 따로 수집한다. 같은 소스를 `examples/entry.rs`와 `src/bin/entry.rs`에 차례로 놓자 실행 출력은 양쪽 모두 `api`였고, 제품 지도에는 bin일 때만 `wrapper`와 해당 `main`이 생겼다. 예제 내부 구조도까지 지원하려면 제품 노드의 분모와 구별되는 표시 범위를 결정해야 한다. [파일 선택](../crates/atlas-extract/src/lib.rs#L710) · [예제 그래프](../../structure-rca-v0.2.0-1796016830624/example-role.json) · [bin 그래프](../../structure-rca-v0.2.0-1796016830624/bin-role.json)

RTT에 표시된 dyn 493개, spawn 14개, 채널 18개는 엣지 개수다. 이들 전체에 대한 독립 정답 집합은 아직 없어 결함 건수나 정확도 비율을 부여할 수 없다. 우선 실행 근거와 종류 보존을 고정한 뒤 각 종류에서 실제 디스패치·프로세스 생성·송수신 양성 및 음성 표본을 대조하는 것이 다음 측정 단위다.

**수정 순서.** Rust 참조와 재귀(1·8)를 같이 수정하고, 지점별 종류·조건을 보존하는 작업(2·7)을 같은 병합 경계에서 검증한다. Rust 소멸(3), C++ 수명·템플릿(4·6), 워커 반환 추적(5)은 별도 대조군으로 검증할 수 있다. 이번 RCA의 인수 기준은 원인 특정과 반례 확보이며, 제품 수정과 전체 회귀 검증은 후속 작업이다.
