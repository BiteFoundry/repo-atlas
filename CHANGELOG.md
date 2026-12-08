# 변경 내역

릴리스 노트에 적는 항목(더한 필드와 읽는 데 필요한 가장 낮은 판, 파싱 캐시 판, 묶은 형식 판)은 `docs/DATA-SCHEMA.md` 20장의 기준을 따른다.

## v0.3.2 (2026-12-08)

`v0.3.1`(`23d19cf`) 이후 Rust·C/C++ 성능 프로파일·루프 병목 신호와 리팩터링·성능 최적화 에이전트 하네스(`atlas-harness`)를 더한 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 선택 필드만 더했고(additive-optional), 없는 이전 데이터는 전과 똑같이 읽힘
  - `CallSite`: `loopDepth` (루프 밖 호출은 생략)
  - `FunctionMetrics`(`--no-code` 전용): `loopDepth`
  - 읽는 데 필요한 가장 낮은 판: 모르는 필드는 받지 않으므로(`deny_unknown_fields`, `validate`의 `field_unknown`) `loopDepth`가 든 데이터는 **`v0.3.2` 이상**의 `repo-atlas`와 뷰어(`viewer/dist/atlas.wasm`)로 읽어야 함
- **파싱 캐시**: `repo-atlas-cpp-cache/19` → **`repo-atlas-cpp-cache/20`**. C/C++ 호출 지점 `loop_depth` 반영을 위해 올린 직후 첫 C/C++ 빌드는 전부 다시 파싱함. 캐시 폴더를 지울 필요는 없음
- **묶은 형식(`packed`)**: 판 **4 유지** (`endLine`·`sites`는 기존과 같이 패킹 시 생략되며 `nested_loop`는 raw JSON·MCP·`atlas-harness`에서 동작)
- **Rust `--append` 주의**: Rust 추출기가 이제 `Function.endLine`과 `Edge.sites`를 채우므로 업그레이드 직후 첫 `--append` 이력 빌드에서는 기존 함수들이 `modified`로 실림

### 주요 변경 사항

- **프로파일 수집 확대 (`ingest-profile`)**: `--format folded`(`perf`·`cargo-flamegraph`·`blondie`·`heaptrack -F` 스택)과 `--format dhat`(`dhat-heap.json`, `alloc` 리프를 거슬러 첫 워크스페이스 함수에 귀속) 파서와 `--format auto` 판별 추가. Rust 심볼 정규화(`::h<16hex>`, `{{closure}}`, `<T as Trait>::f`)와 Rust `Function.endLine` 채움
- **루프 깊이 및 함수 간 중첩 루프 스멜 (`nested_loop`)**: Rust(`syntax.rs::loops`)와 C/C++(`Walker::calls`의 `for`/`range-for`/`while`/`do` 범위) 모두 `CallSite.loopDepth`를 기록하고, `StaticMetrics.loop_depth` 4규칙 스캐너와 7번째 스멜 `SmellKind::NestedLoop`(1-hop 직접 호출, `combined_depth >= 2`)을 `atlas_smells`·`atlas_hotspots`에 추가. Linux에서 `viewer/dist/atlas.wasm` 재빌드
- **`diff-data --delta`**: `repo-atlas diff-data <base.json> --delta <delta.json> [--expect refactor]`로 `repo-atlas update` 산출물을 전체 재빌드 없이 메모리에서 바로 비교·검증함(base 불일치 시 종료 코드 2)
- **리팩터링·성능 최적화 에이전트 하네스 (`crates/atlas-harness`, 바이너리 `atlas-harness`)**: 외부 crates.io 의존성 추가 없이 `atlas-engine`을 인프로세스로 직접 호출하는 폐루프 하네스(`triage`, `run`). `git worktree` 격리, 32KB Context Pack(C/C++ `refs` 포함), 4단계 검증 게이트(Rust `cargo check`/`nextest`/`hyperfine`/`--bench-cmd`/`graph_diff`, C/C++ `cmake`/`ctest --no-tests=error`/`google/benchmark` Mann-Whitney U/`repo-atlas update`→`apply_delta`), `log.jsonl` 기록

## v0.3.1 (2026-12-08)

`v0.3.0`(`6a3dfc6`)에서 늘어난 C/C++ 인덱싱 시간을 복구한 패치 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음(`v0.3.0`과 완전 호환)
- **파싱 캐시**: `repo-atlas-cpp-cache/19` 유지. Windows 등 `libclang`이 단독으로 표준 내장 헤더를 찾는 환경에서는 자동 `-resource-dir` 주입이 빠져 올린 직후 첫 C/C++ 빌드에서 1회 캐시 미스가 발생함. `--no-ir` 빌드는 캐시 키에 `no_ir`를 붙여 기본 빌드 캐시와 분리됨
- **묶은 형식(`packed`)**: 판 **4 유지**

### 주요 변경 사항

- **C/C++ `compdb` 변종 병합 확대 및 `merge_mono_ir` 병렬화**: `-fPIC`/`-fpic` 차이를 무시하고, CMake File API가 없는 외부 `compile_commands.json`에서도 한쪽에만 `*_EXPORTS`/`*_EXPORT`가 붙은 static+shared 쌍을 병합함. 다중 변종(`multi_files`)이 남을 때도 `DebugIndex`를 1회만 만들고 단위별 Mono-IR 투영을 병렬 처리함
- **Release(`-O1`/`-O2`/`-O3`/`-Os`/`-Og`) 및 `--overlay` 공유 PCH 활성화**: 최적화 플래그가 붙은 빌드와 `--overlay` 빌드에서도 공유 PCH를 생성·재사용함. IR 방출(`emit_ir`)은 `-O0` 대신 `-Xclang -disable-llvm-optzns -Xclang -disable-lifetime-markers`를 써서 `-O2` PCH 호환성과 NRVO 소멸자 인접성 판정을 함께 유지함
- **C/C++ 파서 핫패스 경량화**: 번역 단위 루트 순회를 `visit_children`으로 바꾸고, 파일별 캐시 키를 `PathBuf` 대신 `clang::File::get_id()`로 통일하며, `MacroExpansion` 이름 조회를 저장소 파일로 지연하고 `user_destructor` 조회를 메모이제이션함
- **`-resource-dir` 조건부 자동 주입**: 매 번역 단위에 무조건 붙이던 `-resource-dir` 대신 빌드 시작 시 표본 1건만 `<stddef.h>`/`<stdarg.h>` 누락 여부를 프로브해 필요한 환경(비표준 경로 Linux 설치 등)에서만 자동 주입함
- **`--no-ir` 옵션 추가**: `repo-atlas build`와 `repo-atlas update`에서 C/C++ LLVM Mono-IR 방출·스캔을 건너뛸 수 있음. 이 모드에서는 보고서에 `irComplete: false`가 기록됨

## v0.3.0 (2026-12-08)

`v0.2.0`(`4bbb332`) 이후의 변경 전체.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 선택 필드만 더했고(additive-optional), 그 필드가 없는 이전 데이터는 전과 똑같이 읽힘
  - 최상위: `snapshot`, `compileConfig`, `surfaces`, `refs`, `noCode`
  - 함수: `endLine`, `unresolvedCalls`, `indirectCalls`, `meta`, `partial`, `semHash`, `semLines`, `depHash`, `signature`, `metrics`
  - 엣지: `sites`, `candidates`
  - 새 사이드카 스키마: `repo-atlas-delta/1`, `repo-atlas-coverage/1`, `repo-atlas-metrics/1`
  - 읽는 데 필요한 가장 낮은 판: 모르는 필드는 받지 않으므로(`deny_unknown_fields`, `validate`의 `field_unknown`) 이 필드가 든 데이터는 **`v0.3.0` 이상**의 `repo-atlas`로 읽어야 함. 읽는 쪽(MCP 서버, CI의 `validate`)을 먼저 올리고 만드는 쪽(`build`)을 나중에 올릴 것
- **파싱 캐시**: `repo-atlas-cpp-cache/1` → **`repo-atlas-cpp-cache/19`**. 옛 항목은 맞지 않아 올린 뒤 첫 C/C++ 빌드는 전부 다시 파싱함. 캐시 폴더를 지울 필요는 없음
- **묶은 형식(`packed`)**: 판 **4 유지**(`v0.2.0`과 같음). 위의 리팩터링용 필드는 `snapshot` 말고는 패킹할 때 빠짐
- **`update` 주의**: `semLines`가 없는 이전 base 데이터에 `v0.3.0`의 `repo-atlas update`를 돌리면 모든 C/C++ 함수 레코드가 달라져 전부 변경으로 잡히고 delta가 커짐. base를 `v0.3.0`으로 한 번 다시 `build`한 뒤 `update`할 것

### 주요 변경 사항

- **언어 확장**: C/C++와 Rust에 더해 Tcl/Tk, Python, TypeScript/JavaScript, Go 추출기(`build --lang`). C/C++와 Tcl, Python 사이의 호출을 잇는 브리지, TS/JS와 Go의 HTTP 브리지
- **C/C++ 정밀도**: Cluster A~D(템플릿, 다형성 좁히기, Mono-IR 람다, 다형·임시 객체 소멸자, compdb 다중 변종, C++20 concepts), 가상 호출 엣지 보존, 매크로와 콜백 호출의 `via`(`macro:<name>`, `callback:<name>`), 번역 단위 오류 분류와 `partial`, 함수 id 안정화
- **Rust 정밀도와 속도**: stable MIR 직접 호출, Mono-IR로 간접 호출 좁히기, 암시적 `Drop`, 수동 trait 구현(`Display`, `From`, `Default`) 연결, 실행 파일별 의존 범위(`Edge.ctx`). MIR·IR 수집을 한 번에 하고 추출을 병렬로 함
- **MCP 서버**: `repo-atlas mcp`(stdio). 읽기 전용 도구 10개: `atlas_search`, `atlas_trace`, `atlas_symbol`, `atlas_graph_diff`, `atlas_coverage`, `atlas_impact`, `atlas_tests_for`, `atlas_hotspots`, `atlas_refs`, `atlas_smells`. `--report`, 바뀌면 다시 읽는 사이드카 `--delta`, `--coverage`, `--metrics`, 여러 스냅샷 `--data NAME=PATH`
- **리팩터링 분석과 운영 CLI**: `diff-data`(`--expect refactor`, `--renames`), `update`, `gate`, `cdb generate|audit`, `ingest-coverage`, `ingest-profile`, `ingest-history`. `build`에 `--overlay`, `--symlinks`, `--include-root`, `--path-map`, `--snapshot-id`, `--snapshot-label`, `--shard K/N`, `--no-code`, `--clang-resource-dir`
- **Stage 3 감사 보정**: `const` 전역과 필드의 쓰기 오탐 제거, `duplicate`가 `semLines`로 꺼진 `#ifdef` 스텁을 거름, `hub`의 작은 리프 함수를 `low`로 낮춤(`docs/DATA-SCHEMA.md` 16장)
- **문서와 도구**: 에이전트 지침(`docs/skill-draft/repo-atlas/SKILL.md`, `docs/AGENT-PROMPT.md`)을 MCP 리팩터링 흐름에 맞춰 다시 씀, `THIRD-PARTY-NOTICES.md` 갱신, 평가 스크립트 `scripts/eval_cl.py`, `eval_accuracy.py`, `eval_ab.py`, `eval_perf.py`

## v0.2.0 (2026-11-30)

기준 릴리스(`4bbb332`). 스키마 `repo-atlas/1`, 파싱 캐시 `repo-atlas-cpp-cache/1`, 묶은 형식 판 4.
