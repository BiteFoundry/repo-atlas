# repo-atlas 간접 호출 정밀도 개선 명세서 (Stretch Goal: Precision ≥ 95%)

- **기준 커밋**: `eb422f7` (`main`, Waves 2–4 완료 상태)
- **실측 근거**: Stackbite `stackbite-check-2026-12-01` (`report.json`, `oracle.log`), Wave 2C 단형화 IR 실험 (`d2-mono-exp-2026-12-01/RESULT.md`), 기존 명세 (`docs/SPEC.md`)
- **설계 원칙**: `anti-defensive-build` — 추측성 프레임워크·중복 폴백·불필요한 상태/플래그를 넣지 않고, **측정(Phase 0) → 무비용 MIR(Phase 1) → 경량 워크스페이스 Mono-IR(Phase 2) → 잔여 고팬아웃 전용 추적(Phase 3)** 순서로 각 단계가 실측으로 정당화될 때만 전진한다.

---

## 1. 목표와 측정 정의

### 1.1 정량 목표

| 지표 | 현재 (`eb422f7`, Stackbite) | 목표 (Target) | Stretch Goal |
|---|---:|---:|---:|
| **직접 호출 Recall** *(오라클)* | 99.998% (누락 1) | **100%** *(누락 0 — `native.rs:48` 해소)* | **100%** |
| **간접 호출 Recall** *(제네릭·`dyn`·클로저·`spawn`)* | 미측정 *(추정 75~85%)* | **≥ 93%** | **≥ 95%** |
| **간접 호출 Precision** *(전체 간접 엣지)* | 미측정 *(추정 75~85%)* | **≥ 90%** | **≥ 95%** |
| **Stackbite 추출 + 간접 분석 시간** *(warm)* | MIR 72.8s + 추출 17.2s = **90.0s** | **≤ 120s** *(증분 편집 ≤ 20s)* | **≤ 105s** *(추출 ≤ 20s 유지)* |
| **코드 순증 규모** *(Phase 1+2 합산)* | `atlas-extract/src` 40,478 LOC | **순증 ≤ +400 LOC** *(기존 `generic.rs`/`callback.rs` 축소 상쇄)* | **순감 (≤ 0 LOC)** |

### 1.2 간접 호출 분류와 정밀도/재현율 정의

간접 호출은 Rust 추출 그래프의 아래 5개 부류로 정의한다:

1. **정적 단형화 간접 호출 (`Generic/Closure`)**: 제네릭 `T: Trait`, `impl Trait`, trait default method(`Self::m`), 정적 클로저·반복자·`serde`·`syn::Visit` 등 컴파일 타임에 구체 타입으로 단형화되는 호출.
2. **동적 트레이트 디스패치 (`Dyn`)**: `&dyn Trait`, `Box<dyn Trait>`, `Arc<dyn Trait>` 등 vtable 경유 호출.
3. **비동기·스레드 실행 (`Spawn`)**: `thread::spawn`, `tokio::spawn`, scoped thread 클로저/`Future::poll` 진입.
4. **함수 포인터·등록 후 지연 호출 (`FnPtr/Deferred`)**: `fn(...)` 포인터, 함수 포인터 테이블, 외부 crate에 등록된 핸들러/커넥터.
5. **채널·프로세스 경계 (`Chan/Process`)**: 채널 송수신 매칭, `Command` 서브프로세스 경계. *(런타임 값 의존 영역 — D8 단조 확장 대상, IR 정밀도 개선 범위 밖)*

- **간접 Recall** = `컴파일러 단형화 IR + vtable + 관측 샘플이 확인한 워크스페이스 간접 호출 쌍 중 atlas.json에 존재하는 비율`
- **간접 Precision** = `atlas.json의 간접 엣지 중 (1) 실제 컴파일된 단형 인스턴스 또는 Unsize vtable이 존재하고, (2) 해당 호출 지점에 도달 가능한 구현체로 확인된 비율`
  - 자동 하한 측정: `atlas.json`의 간접 엣지 중 **단형화 IR/vtable에 인스턴스 자체가 없는 명백한 오탐**을 전수 검출.
  - 정밀도 확정: 매 단계마다 Stackbite·mdBook·ripgrep·RTT에서 층화 표본(호출 지점 fan-out 구간별 80쌍) 소스 대조로 확정.

---

## 2. 현재 병목 진단 (Stackbite `eb422f7` 실측)

Stackbite의 추론(`conf: "inferred"`) 엣지 **4,479개** 중 **`dyn` 엣지가 3,165개(70.7%)**를 차지한다. `dyn` 1,267개 호출 지점의 fan-out 분포는 극단적으로 편중되어 있다:

| 호출 지점 fan-out 구간 | 지점 수 | 지점 비율 | 엣지 수 | 엣지 비율 | 대표 지점 (Stackbite) |
|---|---:|---:|---:|---:|---|
| `1` | 555 | 43.8% | 555 | 17.5% | 단일 impl |
| `2` | 309 | 24.4% | 618 | 19.5% | 2개 impl |
| `3 ~ 5` | 317 | 25.0% | 1,189 | 37.6% | 소규모 trait |
| `6 ~ 10` | 70 | 5.5% | 497 | 15.7% | `LaunchJournal`, `RecoveryHost`, `SetupHost` |
| `11 ~ 20` | 13 | 1.0% | 197 | 6.2% | `WireMessage::encode/decode` (20), `HostRuntime::launch` (18), `NativeSeatLauncher<P>` (17) |
| `21+` | 3 | 0.2% | 109 | 3.4% | `reclaim_with` (50), `launch_steps` (35), `hold_unsignalled` (24) |
| **합계** | **1,267** | **100%** | **3,165** | **100%** | **상위 86개 지점(6.8%)이 전체 `dyn` 엣지의 25.4%(803개) 생성** |

**핵심 발견 3가지:**
1. **최상위 fan-out 지점 대부분이 진짜 `dyn Trait`가 아니라 제네릭(`T: Trait`)·trait default method(`Self`)다**: `reclaim_with<F: RecoveryFence>`, `WireMessage::encode(&self)`, `NativeSeatLauncher<P>` 등은 `generic.rs`(1,912 LOC)가 AST/SCIP 추론에 실패하면 **"모든 workspace impl로 `dyn` 연결"** 폴백(`generic.rs:19`)을 타면서 fan-out이 폭발한다.
2. **이미 수집 중인 배치 Span-MIR(72.8s, 40/40 타깃) 안에 핵심 컴파일러 사실이 그대로 들어 있다**:
   - `PointerCoercion(Unsize)` → 실제로 `dyn Trait`로 캐스팅된 구체 타입 집합(RTA)
   - 호출 측의 구체 제네릭 인스턴스화 표기(`reclaim_with::<JournalFence>`, `launch_steps::<Installed>`)
   - trait object 메서드에 인자로 넘긴 클로저 (`native.rs:48` 유일 오라클 누락 건!)
3. **외부 crate 내부를 통과하는 콜백(`serde`, `syn::Visit`, `Iterator`, `Future::poll`)만 워크스페이스 MIR 밖에 있다**: `callback.rs`(841 LOC)가 "해당 impl의 모든 메서드로 연결"하는 과잉 추론을 쓰는 이유이며, Wave 2C에서 **워크스페이스 `.ll`만으로도 100% 복구(정밀도 100%)**됨이 이미 증명되었다.

---

## 3. 단계별 아키텍처와 규모 예산

```mermaid
flowchart LR
  P0["Phase 0: Indirect Oracle\n(기준선 Precision/Recall 측정)"] --> P1["Phase 1: Span-MIR RTA + Generic\n(추가 컴파일 0초)"]
  P1 --> G1{"Precision ≥ 95%?"}
  G1 -- "No" --> P2["Phase 2: Workspace Mono-IR\n(Rust 스트리밍 파서, 1-3초 파싱)"]
  P2 --> G2{"Precision ≥ 95%?"}
  G2 -- "No" --> P3["Phase 3: Demand-Driven Flow\n(잔여 fan-out ≥ 2 지점 전용)"]
  G1 -- "Yes" --> Done["완료"]
  G2 -- "Yes" --> Done
  P3 --> Done
```

### Phase 0 — 간접 호출 오라클 선행 구축 (추출기 무변경)

- **Core**: `Core: extract monomorphized calls + @vtable concrete impls from workspace LLVM IR and compare against atlas.json indirect edges, about 260 lines.` *(상한: 780 lines)*
- **구현 위치**: `crates/atlas-extract/src/mono_ir.rs` (Phase 2와 100% 공용 재사용) + 얇은 스캐너 바이너리 + `scripts/indirect-oracle.mjs`.
- **출력 항목 (JSON + 텍스트 요약)**:
  1. **정적 단형화 간접 호출 재현율**: 워크스페이스 `.ll`의 외부/생성 경유 단형 호출 쌍 대비 `atlas.json` 포함률 (`serde`, `Visit`, `Iterator`, 제네릭 `T: Trait`, 클로저).
  2. **`dyn` vtable 오탐 상한**: `atlas.json`의 `dyn` 엣지 중 **(a)** 실제 `Unsize` / `@vtable`이 한 번도 생성되지 않은 타입으로 향하는 엣지 수, **(b)** 제네릭 호출 지점인데 단형화 인스턴스가 0건인 impl로 향하는 엣지 수.
  3. **층화 표본 추출기**: fan-out 구간별(`1`, `2`, `3~5`, `6~10`, `11+`) + `callback`/`spawn`/`fnptr` 결정론적 표본 80쌍 출력(수동 소스 대조용).
- **완료 조건**: Stackbite·mdBook·ripgrep·RTT·repo-atlas 5개 코퍼스의 현재 간접 Recall/Precision 기준선 숫자 확보.

### Phase 1 — 무비용 Span-MIR 기반 `dyn` RTA · 제네릭 인스턴스화 · `dyn`-클로저 통합

- **Core**: `Core: record MIR Unsize coercions, concrete generic call instantiations, and closure arguments passed to dyn calls during mir.parse, then prune/resolve sites in generic.rs and mir_base.rs, about 320 lines.` *(상한: 960 lines; `generic.rs` AST 타입 추론 중복 축소로 순증 최소화)*
- **추가 컴파일 시간**: **0초** (Wave 4A에서 이미 수집하는 40/40 타깃 `-Zunpretty=mir` 파싱 패스 `mir.parse` 248ms에 ~100ms만 추가).
- **3가지 컴파일러 법칙**:
  1. **Law I1 (MIR `Unsize` RTA for `dyn Trait`)**: 제품 타깃 MIR에서 `PointerCoercion(Unsize)`로 `dyn Trait`에 강제 변환된 구체 타입 집합 `Unsized(Trait)`를 수집한다. 실제 `dyn Trait` 호출 지점은 `Unsized(Trait)`와 교집합만 유지한다.
  2. **Law I2 (MIR Concrete Generic Instantiations)**: 제네릭 함수 `f<T: Trait>` / trait default method `Trait::default_m` 호출 지점의 MIR 호출 인자 타입(`f::<Concrete>`, `<Concrete as Trait>::default_m`)을 수집해 `generic.rs`의 AST 추론 결과를 보강/대체한다.
  3. **Law I3 (Closure Passed to `dyn` Trait Method)**: MIR에서 `&dyn Trait` 메서드 호출 인자로 워크스페이스 클로저가 전달될 때, 해당 trait 구현체의 메서드가 `Fn`/`FnMut`/`FnOnce` 파라미터를 호출하면 호출자 → 클로저 내부 호출 엣지를 연결한다. *(Stackbite 마지막 직접 오라클 누락 `native.rs:48` 해소)*

### Phase 2 — 고속 병렬 워크스페이스 Mono-IR (외부 경유 콜백·vtable 정밀 교차, 기본 포함)

- **Core**: `Core: emit workspace-only debuginfo=1 LLVM IR in one batch cargo check/build pass, stream-parse defines/calls/vtables/inlinedAt in parallel Rust, contract external-crate callbacks and intersect dyn vtables, about 420 lines.` *(상한: 1,260 lines; `callback.rs` 841 LOC 축소/제거로 순감 목표)*
- **Wave 2C 실패 원인 2가지의 구조적 해결**:
  1. **`#[inline(always)]` 경계 소실 오탐 해결** (`Walk::next` 7 FPs): IR `call`/`invoke`의 `!dbg !N` → `DILocation(inlinedAt: ...)` 체인을 따라 **첫 번째 워크스페이스 `DISubprogram` 프레임에서 축약을 중단**한다.
  2. **`drop_in_place` 미도달 정리 오탐 해결** (RTT `None` 필드 3 FPs): `core::ptr::drop_in_place` 심볼은 IR 축약에서 건너뛴다. *(Drop은 이미 99.9%+ 정밀도인 `implicit_drop.rs` MIR drop-flow가 전담)*
- **적용 대상**:
  - 외부 crate 경유 정적 단형화 콜백(`serde`, `syn::Visit`, `Iterator`, `Future::poll`) → `callback.rs`의 "구현체 모든 메서드 연결" 휴리스틱 대체.
  - 최종 링크/코드젠 단위의 `@vtable` 엔트리 집합 → Phase 1의 MIR `Unsize` RTA를 외부 crate 내부에서 일어나는 `Unsize`까지 완전 보완.

### Phase 3 — 조건부 Demand-Driven Receiver-Origin Flow (Stretch Goal 95% 마무리)

- **발동 조건**: Phase 1+2 완료 후에도 Phase 0 오라클 기준 **간접 Precision < 95%**이고, 잔여 오탐의 주원인이 **호출 지점별 `dyn` / `fn` 포인터 객체 혼선**으로 실측된 경우에만 실행.
- **Core**: `Core: backward intra/inter-procedural origin walk on MIR places for residual sites with fan-out ≥ 2 only, about 300 lines.` *(상한: 900 lines)*
- **핵심 원리**:
  - Phase 1+2 이후 이미 fan-out 1로 좁혀진 지점은 건드리지 않는다.
  - 잔여 fan-out ≥ 2 지점(Stackbite 기준 예상 < 100개)의 receiver/callee local `_x`에서 역방향으로 필드 생성자, 호출자 인자, 로컬 대입을 최대 1-call-site 문맥으로 추적해 실제로 유입되는 구체 타입/함수 포인터 부분집합만 남긴다.
  - 추적 중 동적 컨테이너(`HashMap`, 외부 반환값 등)를 만나면 해당 지점은 Phase 1+2의 RTA 집합을 그대로 유지한다.

---

## 4. 런타임 비용 절감 전략 (필수 최적화 항목)

| 절감 기법 | 제거되는 낭비 | 기대 절감 효과 |
|---|---|---|
| **1. Phase 1 = 기존 배치 MIR 재사용** | 별도 `cargo` 호출 0회 | 추가 컴파일 **0초**, 파싱 **+0.1초** |
| **2. 워크스페이스 전용 `.ll`만 emit** *(Wave 2C에서 전체 IR과 100% 동일 입증)* | 외부 의존성 `.ll` 생성·디스크 I/O·파싱 제거 | IR 크기 **3x~6x 감소** (mdBook 946→164 MiB, RTT 1,048→257 MiB) |
| **3. Rust 네이티브 `par` 스트리밍 바이트 스캐너** *(외부 파서 의존성 0)* | Wave 2C Python 파싱(24~120초) 및 일반 IR 명령어 파싱 제거 | `define`/`call`/`invoke`/`@vtable`/`!DILocation`/`!DISubprogram` 6종 라인만 스캔 → **1~3초 파싱 (30~50x 단축)** |
| **4. MIR + LLVM IR 단일 래퍼 배치 수집 + `CARGO_INCREMENTAL=1` 캐시 유지** | 중복 Cargo 그래프 해석 및 의존성 재컴파일 제거 | 증분 편집 빌드 **4~9초**, Stackbite warm 추가 비용 **~25~45초 이내** |
| **5. Phase 3 Demand-Driven (잔여 fan-out ≥ 2 지점만)** | 전프로그램 모든 변수 points-to 계산 제거 | 분석 대상 **>92% 스킵**, 실행 시간 **< 1초** |
| **6. `drop_in_place` IR 탐색 즉시 차단** | 수만 개의 drop glue 체인 그래프 순회 제거 | IR 축약 시간 **~40% 단축** + RTT 오탐 3건 동시 제거 |

### 예상 런타임 예산 (Stackbite 40타깃 기준)

| 단계 | SCIP 색인 *(고정)* | 컴파일러 수집 (MIR / +Mono-IR) | Rust 추출 + 간접 분석 | 추출+수집 소계 *(색인 제외)* |
|---|---:|---:|---:|---:|
| **현재 (`eb422f7`)** | ~210s | 72.8s (MIR) | 17.2s | **90.0s** |
| **Phase 1 완료** | ~210s | 72.8s (MIR만) | **17.5s** | **90.3s (+0.3s)** |
| **Phase 2 완료 (warm)** | ~210s | ~95~110s (배치 MIR+WS `.ll`) | **19~21s** *(스트리밍 파싱 2~3s)* | **~115~130s** |
| **Phase 2 증분 편집** | *(캐시/증분)* | ~10~15s | **19~21s** | **~30~36s** |
| **Phase 3 완료 (warm)** | ~210s | ~95~110s | **20~22s** *(+0.5~1s)* | **~116~132s** |

---

## 5. Added guards (명세에 포함되는 최소 경계 조건)

| Guard | 일반 사용에서 닿는 조건 | 사용자가 보는 결과 |
|---|---|---|
| **IR `inlinedAt` 첫 워크스페이스 경계 중단** | `#[inline(always)]` 워크스페이스 함수가 외부 반복자/헬퍼에 인라인될 때 | 중간 워크스페이스 함수를 건너뛰지 않고 소스 기준 첫 워크스페이스 호출 대상에만 연결 |
| **`drop_in_place` IR 축약 제외** | LLVM IR이 타입별 drop glue를 생성할 때 | Drop 엣지는 기존 MIR `drop_flow` 단일 원천에서만 생성 |
| **워크스페이스 크레이트 `.ll` 필터** | 배치 래퍼가 Cargo 의존성 크레이트를 컴파일할 때 | 외부 의존성은 `.ll`을 쓰지 않고 정상 컴파일, 워크스페이스 제품 타깃만 `.ll` 기록 |
| **Demand-Driven 컨테이너/외부 경계 정지** | Phase 3 역추적이 `HashMap`·외부 반환값 등 동적 저장소에 닿을 때 | 해당 지점은 Phase 1+2의 RTA 집합을 그대로 유지 |

---

## 6. Left out, and the result (의도적으로 제외하는 것)

- **전프로그램 SVF / `rustc_private` 커스텀 드라이버**: 구현·유지보수·툴체인 결합 비용이 과대하므로 만들지 않는다. 고정 Rust 1.99.1의 배치 Span-MIR + 워크스페이스 `.ll` + Demand-Driven 역추적을 사용한다.
- **동적 문자열 키 레지스트리(`HashMap<String, Box<dyn Handler>>`) 및 FFI 동적 심볼(`dlsym`/`GetProcAddress`) 정적 풀이**: 런타임 입력 의존이라 정적 분석 대상에서 제외한다. 해당 지점은 등록된 핸들러 전체 집합(RTA) 또는 D8 `unresolved`로 표기된다.
- **런타임 계측 트레이스(`llvm-xray` / ETW) 통합**: 테스트 실행 환경과 커버리지에 종속되므로 기본 추출 파이프라인에 넣지 않는다.
- **`--scip` 단독 모드용 이중 AST 추론기 유지**: AST 중복 추론기를 새로 늘리지 않는다. `--scip` 단독 모드는 기존 SCIP 기반 기본 그래프만 생성한다.
- **새 CLI 세부 토글 플래그 남발 (`--enable-rta`, `--enable-mono-ir`, `--precision=high`, `--fanout-threshold` 등)**: Phase 1~3 모두 기본 `repo-atlas build` 파이프라인에 단일 모드로 통합한다.

---

## 7. 확정된 소유자 결정 (2026-12-02)

1. **D-I1 (Phase 2 워크스페이스 Mono-IR 기본 포함)**: **확정 — 기본 포함.** 별도 모드 플래그 없이 기본 `repo-atlas build`에 통합한다.
2. **D-I2 (명세 문서 저장 위치)**: **확정 — 저장소 `docs/SPEC-indirect-call-precision.md` 보관.**
3. **D-I3 (착수 순서)**: **확정 — Phase 0(간접 호출 오라클 구축 + 5개 코퍼스 기준선 측정) 먼저 진행.**
