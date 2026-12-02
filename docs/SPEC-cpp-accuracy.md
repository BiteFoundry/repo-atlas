# repo-atlas C/C++ 정확도 개선 명세서 (Target: Direct 100% / Indirect Precision ≥ 95%)

- **기준 커밋**: `4836efe` (`main`, Rust Direct 100% / Mono Indirect 100% / Precision 95.65% 완료 상태)
- **대상 크레이트**: `crates/atlas-cpp` (14개 파일, 18,673 LOC) + 공용 LLVM IR 스캐너 `crates/atlas-extract/src/mono_ir.rs` (725 LOC)
- **설계 원칙**: `anti-defensive-build` — 추측성 프레임워크·중복 파서·정밀도 토글 플래그를 만들지 않고, **측정(Phase 0) → 무비용 AST/격리 보강(Phase 1) → 공용 `mono_ir.rs` 기반 Clang 워크스페이스 Mono-IR 기본 통합(Phase 2) → 잔여 고팬아웃 가상/콜백 할당 사이트 분리(Phase 3)** 순서로 각 단계가 실측 근거로 정당화될 때만 전진한다.

---

## 1. 목표와 측정 정의

### 1.1 정량 목표

| 지표 | 현재 (`4836efe`) | 목표 (Target) | Stretch Goal |
|---|---:|---:|---:|
| **직접 호출 Recall** *(Clang LLVM IR 오라클)* | 미측정 *(수동 표본 30~75건 대조만 존재)* | **100%** *(누락 0)* | **100%** |
| **단형화/템플릿/STL 콜백 Recall** *(LLVM IR 오라클)* | 미측정 | **≥ 98%** | **100%** |
| **간접 호출 Precision** *(가상 `dyn`·함수 포인터·`std::function`·템플릿 의존, 80쌍 소스 대조)* | 미측정 | **≥ 90%** | **≥ 95%** |
| **실행 시간 비용** *(warm 캐시 기준)* | `lz4` 0.38s / `leveldb` 7.1s / `ninja` 6.8s | **≤ 2.0x** *(변경 없는 TU `.ll` 캐시 0ms, IR 스캔 ≤ 2s)* | **≤ 1.5x** |
| **CLI 인터페이스** | `repo-atlas build <dir>` | **기본 포함(default-on)**, 별도 정밀도 토글 플래그 0개 | 동일 |

### 1.2 벤치마크 코퍼스 (4개 오픈소스 + 6개 내장 픽스처)

| 코퍼스 | 언어 / 빌드 | 고정 커밋 | 핵심 정확도 검증 축 |
|---|---|---|---|
| **lz4** | C / CMake+Ninja (`build/cmake`) | `4e51256a` (`watch/cpp/lz4.json`) | C 함수 포인터, 디스패치 테이블, 매크로, `static` 크로스-TU 병합, FFI |
| **leveldb** | C++ / CMake+Ninja | `bb74ef73` (`watch/cpp/leveldb.json`) | 다층 가상 상속(`Env`, `Iterator`, `WritableFile`, `Comparator`, `FilterPolicy`), 스레드/condvar, 테스트 격리 |
| **ninja** | C++ / CMake+Ninja | `1a8fee23` (`watch/cpp/ninja.json`) | CLI 서브커맨드, 가상 `DiskInterface`/`Status`, 생성 헤더(`browse_py.h`), 서브프로세스 |
| **fmt** | Modern C++17/20 / CMake+Ninja | Phase 0 클론 시점 릴리즈 태그 고정 | 헤비 함수/클래스 템플릿, `if constexpr`, 람다, STL 콜백, 오버로드, 외부 의존성 0 |
| **내장 픽스처 6종** | C/C++ | 저장소 내 `fixtures/cpp-*` | `cpp-mini`, `cpp-indirect`, `cpp-precise`, `cpp-tests`, `cpp-cli`, `cpp-http` 회귀 게이트 |

### 1.3 호출 분류 및 오라클 정의
1. **직접 호출 (`Direct`)**: 컴파일된 워크스페이스 TU LLVM IR에서 워크스페이스 함수 `A`가 워크스페이스 함수 `B`를 직접 `call`/`invoke`하는 쌍(암묵적 생성자/소멸자·오버로드 연산자·매크로 확장 포함).
2. **단형화/템플릿/STL 콜백 (`Mono Indirect`)**: 워크스페이스 함수 `A`가 STL/외부 헤더(`std::sort`, `std::for_each`, `std::visit`, `std::thread`, `qsort`, 템플릿 중간 프레임 등)를 거쳐 워크스페이스 함수 `B`를 호출하는 쌍 — `!dbg` `DILocation(inlinedAt: ...)` 체인에서 **최초 워크스페이스 경계**까지만 축약.
3. **가상 디스패치 (`Virtual dyn`)**: `p->f()` / `r.f()` 가상 호출. LLVM IR의 제품 vtable(`@_ZTV...` Itanium ABI, `@"??_7...` MSVC ABI)에 한 번도 나타나지 않은 클래스의 override는 명백한 오탐 하한으로 자동 검출.
4. **함수 포인터·콜백·스레드·채널 (`Indirect`)**: `indirect.rs`가 추적하는 함수 포인터, 함수 테이블, `std::map` 콜백 표, `std::function`/`std::bind`, `std::thread`/`pthread_create`, condvar 큐.

---

## 2. 현재 `atlas-cpp` 구조 진단 (`4836efe`)

`crates/atlas-cpp/src`(18,673 LOC)는 `libclang` AST 단일 소스로 동작하며 4가지 구조적 공백이 있다:
1. **컴파일러 오라클 부재**: `scripts/cpp-compare.mjs`는 수동 정답 표본(저장소당 30~75개 엣지)만 검사하므로 실제 누락(Recall)과 가상/간접 오탐(Precision) 분포를 모른다.
2. **AST 단독의 템플릿·STL·dead-branch 한계**: `parse.rs`의 템플릿 매개변수 수신자(`unresolvedTypeParam`), 의존 기반 초기화(`: View<Char>(p, n)`), STL/외부 헤더 내부 콜백, `if constexpr`/매크로 dead branch는 `libclang` 미인스턴스화 AST에서 복구할 수 없다.
3. **가상 호출(`dyn`) 전수 팬아웃**: `crates/atlas-cpp/src/lib.rs:1351-1436`이 `p->f()`를 저장소 내 모든 override로 연결한다(제품 vtable RTA 없음, 객체 생성 사이트 분리 없음).
4. **`indirect.rs`의 전역 필드 병합**: `crates/atlas-cpp/src/indirect.rs:7-9`가 명시하듯 flow-insensitive·field-based라 서로 다른 객체 인스턴스의 콜백/함수 포인터 필드가 하나로 섞이며, `std::map` 함수 테이블 엣지(`RESULT-cpp-3.md:97`)가 미연결 상태다.

**핵심 재사용 자산**: `crates/atlas-cpp/Cargo.toml:12`가 이미 `atlas-extract`에 의존하고 있으며, `crates/atlas-extract/src/mono_ir.rs`(725 LOC, 외부 의존성 0)가 이미 병렬 스트리밍 LLVM IR 파싱과 `!dbg inlinedAt` 최외곽 경계 축약을 구현해 두었다. 새 IR 파서를 쓰지 않고 `mono_ir.rs`를 소폭 일반화(~110 LOC)해 100% 재사용한다.

---

## 3. 단계별 아키텍처와 규모 예산

```mermaid
flowchart LR
  P0["Phase 0: Clang LLVM IR Oracle\n(mono_ir.rs 재사용 + 4-코퍼스 기준선)"] --> P1["Phase 1: AST/격리 보강\n(추가 컴파일 0초)"]
  P1 --> P2["Phase 2: Workspace Clang Mono-IR\n(기본 포함 + TU 캐시 + vtable RTA)"]
  P2 --> G2{"80-pair Precision >= 95%?"}
  G2 -- "No" --> P3["Phase 3: Allocation-Site 분리\n(가상 수신자 + indirect.rs 인스턴스)"]
  G2 -- "Yes" --> Done["완료"]
  P3 --> Done
```

### Phase 0 — C/C++ 컴파일러 오라클 선행 구축 (추출기 무변경)
- **Core**: `Core: extend mono_ir.rs with C/C++ vtable prefixes and file:line debug index, plus scripts/cpp-oracle.mjs for direct/mono recall and 80-pair sampling, about 270 lines.` *(상한: 810 lines)*
- **산출물**:
  - `mono_ir.rs` 확장: Itanium(`@_ZTV`) + MSVC(`@"??_7`) vtable 글로벌 파싱, C/C++ `DISubprogram`(파일·줄·함수명/linkageName) 매핑, C++ 소멸자(`~T`) 선택적 포함.
  - `mono-ir-scan` 바이너리 C/C++ 입력 지원 (`--lang cpp` 또는 `atlas.json`의 `repo.lang` 자동 감지).
  - `scripts/cpp-oracle.mjs` + `scripts/cpp-oracle.test.mjs`: Direct Recall, Mono Indirect Recall, vtable 미생성 override 오탐 상한, 4개 코퍼스 결정론적 층화 80쌍 표본 추출.
  - 4개 코퍼스 기준선 + 80쌍 소스 대조 판정표(`cpp-phase0-2026-12-02/report-phase0.md`, `audit-verdicts.tsv`).

### Phase 1 — 무비용 AST·테스트 격리·기존 결함 정리 (Phase 0 실측 기반)
- **Core**: `Core: fix Phase 0 measured direct misses, isolate test-only virtual overrides and indirect writes, and link std::map function tables in atlas-cpp, about 220 lines.` *(상한: 660 lines)*
- **범위**: Phase 0 오라클에서 실제로 관측된 직접 호출 누락·테스트 전용 override/필드 유입·`std::map` 콜백 표·의존 기반 초기화 누락만 겨냥한다(추측성 패턴 추가 금지).

### Phase 2 — 워크스페이스 Clang Mono-IR 기본 통합 (Default-On)
- **Core**: `Core: emit cached workspace-only -S -emit-llvm -gline-tables-only IR per TU in atlas-cpp, scan with mono_ir.rs, promote monomorphized/STL calls, and prune virtual overrides by product vtables, about 320 lines.` *(상한: 960 lines)*
- **핵심 최적화**:
  - 기존 `compdb.rs`가 이미 정규화한 clang 인자에 `-S -emit-llvm -gline-tables-only -O0`만 붙여 `cpp-worker` 병렬 워커와 동일한 풀에서 워크스페이스 TU만 `.ll` 생성.
  - 기존 `cache.rs` 헤더 해시 키에 `.ll` 요약(또는 `.ll` 추출 결과)을 같이 캐시해 **변경 없는 TU는 재컴파일 0ms**.
  - MSVC(`cl`/`clang-cl`) 컴파일 명령도 이미 `compdb::msvc_to_clang`을 거치므로 Windows MSVC/Linux/macOS 동일 파이프라인.
- **적용 법칙**:
  - **Law C-I1 (Monomorphized Template & STL Callback Promotion)**: LLVM IR이 확인한 워크스페이스 단형화 호출 쌍을 `via: "mono"` 엣지로 승격하고, 컴파일러에서 단형화 인스턴스가 0건인 템플릿 의존 추정 엣지를 제거.
  - **Law C-I2 (Product VTable RTA)**: 가상 호출 `p->f()`의 후보 override를 제품 TU vtable(`@_ZTV` / `@"??_7`)에 실제 존재하는 클래스와 교집합으로 축소.
  - **Law C-I3 (Inline Boundary Preservation)**: `mono_ir.rs`의 `!dbg inlinedAt` 최외곽 워크스페이스 프레임 규칙으로 헤더 인라인/STL 내부 호출의 경계 소실 오탐 차단.

### Phase 3 — 조건부 할당 사이트별 객체 인스턴스 분리 (Stretch Goal ≥ 95%)
- **발동 조건**: Phase 2 완료 후 80-pair 확정 정밀도 < 95%이고, 잔여 오탐의 주원인이 **다중 인스턴스 가상 객체 또는 콜백 구조체 필드 혼선**으로 실측된 경우에만 실행.
- **Core**: `Core: propagate concrete subclass and callback-holder allocation sites across struct literals, 1-hop constructors, and getters for residual fan-out >= 2 sites, about 280 lines.` *(상한: 840 lines)*
- **원리**: Rust Track A(`4836efe`)와 동일하게 `new Concrete`/`std::make_unique<Concrete>`/`std::make_shared<Concrete>`/스택 구체 객체 및 콜백 보유 구조체의 할당 사이트만 1-hop 생성자·단순 getter로 전파하고, 재대입/알 수 없는 수신자는 즉시 Phase 2 RTA 집합으로 폴백한다.

---

## 4. Added guards (전체 명세 수준)

| Guard | Ordinary trigger | User sees |
|---|---|---|
| TU별 `.ll` 생성 실패 시 해당 TU는 기존 `libclang` 결과 유지 | 시스템 전용 확장이나 미생성 헤더로 특정 TU가 `-emit-llvm`에 실패 | 빌드 전체가 깨지지 않고 해당 TU 오류를 `--report`에 기록하며 나머지 TU의 Mono-IR은 정상 적용 |
| 제품 vtable 집합이 비어 있는 인터페이스(예: 외부 라이브러리에서만 구현)는 RTA 프루닝 건너뜀 | 저장소 밖 DLL/헤더에서 생성된 구현체를 가상 호출함 | 기존 override 목록을 유지해 false negative 방지 |
| `cache.rs` 해시 키에 clang 버전·정규화 인자·헤더 해시 포함 | 헤더 또는 컴파일 플래그 수정 후 재실행 | 오래된 `.ll` 캐시를 재사용하지 않고 변경된 TU만 다시 생성 |

## 5. Left out, and the result
- **별도 C++ LLVM IR 파서 신규 작성**: 미구현 — `atlas-extract::mono_ir`를 확장 재사용해 중복 코드(~700 LOC)를 없앤다.
- **정밀도 모드/토글 CLI 플래그(`--precision`, `--no-mono-ir`)**: 미구현 — Rust와 동일하게 기본 포함(default-on) 단일 경로만 유지한다.
- **`dlopen`/`dlsym`, 인라인 어셈블리, `reinterpret_cast` 함수 포인터, 사전 빌드 외부 바이너리 내부 콜백**: 범위 밖 — 정적 컴파일러 IR에 없는 런타임 바인딩은 추적하지 않는다.
- **전체 프로그램 SVF / Andersen 포인트-투 분석**: 미구현 — `HashMap`/컨테이너 내부 임의 알리아싱 객체는 Phase 2 vtable RTA 집합으로 남는다.
