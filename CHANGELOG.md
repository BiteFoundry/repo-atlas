# 변경 내역

릴리스 노트에 적는 항목(더한 필드와 읽는 데 필요한 가장 낮은 판, 파싱 캐시 판, 묶은 형식 판)은 `docs/DATA-SCHEMA.md` 20장의 기준을 따른다.

## v0.12.1 (2026-12-26)

`v0.7.0`(`162b263`)에서 유입된 MCP 서버의 질의당 전체 파일 SHA-256 읽기(429–519 MB atlas에서 질의당 2.2–2.9초)와 시작 지연(1.6초 → 6–13초) 회귀를 해소하고, `atlas_smells`의 Linux cgroup 반복 읽기를 제거하며, I/O·지연 회귀 방지 게이트(`scripts/eval_perf.py` + `scripts/check.sh`)와 릴리스 바이너리 함수 심볼(`.symtab` / Windows PDB `-symbols.zip`)을 추가한 패치 릴리스. 신규 외부 크레이트 0개, `#![forbid(unsafe_code)]`, `atlas-wasm`의 `lz4_flex`/`postcard` 미포함, `atlas-harness`의 `atlas-cpp` 비의존 경계를 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-coverage/1`, `repo-atlas-metrics/1`, `ABIN` v1, `atlas-harness-progress/1`, `atlas-harness-status/1` **유지**
- **MCP 파일 변경 감지 계약 (`docs/DATA-SCHEMA.md`와 일치 복원)**:
  - `repo-atlas mcp`의 파일 변경 감지가 `v0.6.0`과 동일한 `mtime + len` 메타데이터 비교로 복원됐다(atlas 슬롯, `--delta`, `--coverage`, `--metrics`, 경로 기반 `atlas_graph_diff` 캐시 키 공통). 파일 크기와 수정 시각(`mtime`)이 모두 같은 상태로 인위 교체(`utimes`)된 파일은 다음 변경 또는 재시작 전까지 기존 메모리 상태를 유지한다.
  - `repo-atlas mcp`는 `.json` 입력 로드·리로드 시 사용자 `ABIN` 캐시를 읽거나 쓰지 않고 단일 스트리밍 로더를 사용한다(명시적 `.abin` 입력은 기존대로 직접 로드 지원).
- **파싱 캐시 (`EXTRACT_VERSION = 1`, `repo-atlas-cpp-cache/28` / `AC28` 유지)**: `v0.12.0`에서 생성한 `.r28` TU/PCH 캐시를 100% 재사용한다.
- **묶은 형식(`packed`)**: 판 **4 유지**(`atlas-engine` `OnceLock` 및 `v0.12.1` 버전 동기화에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.12.1`**으로 동기화

### 주요 변경 사항

- **MCP 질의당 0바이트 읽기 & 시작 속도 복원 (`crates/atlas-cli/src/mcp/mod.rs`, `crates/atlas-cli/tests/mcp.rs`, `crates/atlas-engine/src/hotspots.rs`)**:
  - `FileStamp`에서 `content_hash` SHA-256 계산을 제거해 미변경 파일에 대한 `tools/call`·사이드카·`atlas_graph_diff` 페이지네이션 파일 읽기를 **0바이트**로 복원
  - `mcp::load_initial`/`load_reload`가 `.json` 입력에서 `use_bin_cache = false`로 직독하도록 변경해 불필요한 SHA-256 2~3회 및 동기 `.abin` 직렬화를 제거(정규 `build` JSON 시작 읽기 `5.00×`/`2.24×` → `2.00×`, `v0.6.0` 수준 복원)
  - `atlas_engine::hotspots::map_functions`가 `std::thread::available_parallelism()`을 `OnceLock`으로 1회 캐싱하도록 수정해 Linux cgroup v2에서 `atlas_smells` 반복 호출 시 발생하던 매 호출 81B `/proc/self/cgroup`·`cpu.max` 읽기를 제거
  - `reload_tests`에서 `force` 오류 복구(마지막 정상 mtime 복원) 및 `.abin` 미생성을 검증하고, `tests/mcp.rs`에 Linux `/proc/<pid>/io` `rchar` 0바이트 읽기·`.abin` 미생성 통합 테스트(`unchanged_files_are_not_read_again`) 추가
- **I/O·지연 회귀 방지 게이트 & 자가 도그푸딩 레시피 (`scripts/eval_perf.py`, `scripts/eval_accuracy.py`, `scripts/check.sh`, `docs/DATA-SCHEMA.md`, `docs/BUILD-GUIDE.md`)**:
  - `scripts/eval_perf.py`에 Linux `/proc/<pid>/io` 기반 `mcp.startupReadBytes`, `mcp.validateMs`, 도구별 워밍업 이후 `readBytesTotal`/`readBytesPerCall` 계측과 `--gate-io`(`--report` 지정 시 의도된 `atlas_coverage` 재읽기 제외), `--gate-startup-io`(`<= 2.5×`, 정규 `build` JSON용), `--gate-latency`(`LOOKUP_TOOLS` p95 `<= 10 ms` 및 `startupMs <= 1.5× validateMs`) 추가(Linux I/O 카운터 읽기 실패 시 exit 2)
  - `scripts/check.sh` oracle 단계에서 자체 atlas에 `--gate-io --gate-startup-io`를 자동 실행하도록 연결하고 `docs/BUILD-GUIDE.md` 7.9절에 `repo-atlas` 자체로 성능 회귀를 추적하는 도그푸드 절차를 문서화
- **릴리스 바이너리 함수 심볼 제공 (`Cargo.toml`, `.github/workflows/release.yml`, `README.md`, `docs/OS-SUPPORT.md`)**:
  - `[profile.release]`를 `strip = "debuginfo"`로 전환하고, Linux `zigbuild`는 `zig cc 0.13.0`의 전체 스트립을 우회해 `CARGO_PROFILE_RELEASE_STRIP=false` + `LD_LIBRARY_PATH="$SYSROOT/lib" rust-objcopy --strip-debug`(부재 시 2-인자 `zig objcopy`) 후 `readelf`로 `.symtab` 보존·`.debug_info` 부재·`FUNC` 심볼을 검증(macOS는 `nm` 검증)
  - Windows x64/ARM64는 기존 MSVC PDB(`repo_atlas.pdb`, `atlas_harness.pdb`)를 `repo-atlas-v0.12.1-<target>-symbols.zip`으로 GitHub Release에만 첨부(npm 패키지 크기 무영향)

## v0.12.0 (2026-12-25)

`atlas-harness` 실전 마찰 제거(준비 워크스페이스 `.git/` 전 깊이 격리), 에이전트 추론 강도·토큰 예산 제어(`--effort`, `rsi.max_tokens`, `--agent agy` 예산 거부, 예산 상향 `--resume`), 그리고 교차 라운드·재시도 학습 루프 고도화(diff-digest `edit` 메모리, train 오라클 불일치 복원, 빌드 실패 통계 기록, v2 `exhausted` 회피 및 토너먼트 전략 순환)를 통합한 마이너 릴리스. 신규 외부 크레이트 0개, `#![forbid(unsafe_code)]`, `atlas-wasm`의 `lz4_flex`/`postcard` 미포함, `atlas-harness`의 `atlas-cpp` 비의존 경계를 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-coverage/1`, `repo-atlas-metrics/1`, `ABIN` v1, `atlas-harness-progress/1`, `atlas-harness-status/1` **유지** (`log.jsonl`, `report.json`, `rsi-memory.jsonl`은 기존 스키마에 선택 키 `edit`, `fnHash`, `strategy` 및 v2 빌드 실패 행의 `changedFiles`/`stats`만 추가되어 하위 호환 유지)
- **v2 설정 지문 & `--resume` 호환성**:
  - 예산 상향 `--resume`을 지원하기 위해 `rsi.max_cost_usd`와 `rsi.max_tokens`를 `s0_config_sha256`과 `agent_config_sha256` 양쪽에서 제외했다. `v0.11.0`에서 `max_cost_usd`를 설정해 중단된 실행은 `v0.11.0`으로 마무리해야 한다(`max_cost_usd` 미설정 실행과 `--baseline-only` 후 전환은 지문이 바이트 단위로 동일하다).
  - `max_cost_usd` 또는 `max_tokens`로 중단된 실행의 상한을 높이거나 제거하고 `--resume`하면 `stopReason`을 초기화하면서 누적 라운드·경과 시간·사용량을 보존한 채 이어서 실행한다(상한을 유지한 채 재개하면 에이전트 호출 0회로 즉시 동일 사유 종료).
  - `--agent agy`는 토큰·비용을 보고하지 않으므로 `rsi.max_cost_usd` 또는 `rsi.max_tokens`와 함께 지정하면 시작 시 오류로 거부한다.
  - `--effort`는 지정된 경우에만 `agent_config_sha256`에 포함된다(미지정 시 `v0.11.0`과 동일).
- **`.git/` 격리 주의 사항**:
  - 전 깊이 `.git` 생략이 `p4_have` `external_inputs` 워크에도 적용되므로 외부 입력 폴더 안에 `.git`을 둔 경우 `snapshotId`가 달라진다.
  - 빌드 스크립트가 후보 슬롯 안에서 `git describe`/`git rev-parse` 등을 호출하면 `.git`이 생략되어 저장소를 찾지 못한다.
  - `v0.11.0`에서 `.git`을 포함한 `prepared` 실행을 `v0.12.0`으로 `--resume`하면 `originalClientDrifted`가 보고되므로 새 실행으로 시작해야 한다(v1 Git 워크트리 동작은 무영향).
- **파싱 캐시 (`EXTRACT_VERSION = 1`, `repo-atlas-cpp-cache/28` / `AC28` 유지)**: `v0.11.0`에서 생성한 `.r28` TU/PCH 캐시를 100% 재사용한다.
- **묶은 형식(`packed`)**: 판 **4 유지**(`v0.12.0` 버전 동기화에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.12.0`**으로 동기화

### 주요 변경 사항

- **준비 워크스페이스 `.git/` 전 깊이 격리 (`crates/atlas-harness/src/{baseline.rs, prepare.rs}`)**:
  - `prepared` 트리 워크, `prepare`(루트 및 링크된 외부 입력 폴더), `p4_have` `external_inputs` 워크에서 모든 깊이의 `.git` 항목(디렉터리, 워크트리/서브모듈 파일, 심볼릭 링크)을 일관 생략해 원본 Git 저장소의 거대한 `.git/`이 후보 슬롯 복사·해시·동결로 유입되는 문제를 제거
  - `verify_prepared`는 구버전 `v0.11.0` `prepared_manifest`의 `.git` 경로 구성요소를 포함한 레거시 파일 행을 건너뛰도록 호환 처리(v1 Git 워크트리 미변경)
- **에이전트 추론 강도(`--effort`) · 토큰 예산(`rsi.max_tokens`) · 예산 상향 `--resume` (`crates/atlas-harness/src/{main.rs, agent.rs, config.rs, usage.rs, workspace.rs, workspace/round.rs}`)**:
  - `atlas-harness run`에 `--effort <low|medium|high|xhigh|max>`(`requires = "agent"`, `conflicts_with = "agent_cmd"`)를 추가해 `claude`(`--effort`), `codex`(`-c model_reasoning_effort=...`, 후행 `-` 앞), `agy`(`--effort`) 프리셋에 전달
  - `[rsi] max_tokens`(`> 0`)를 추가해 `AgentUsage::total_tokens()`(`input + output + cache_read + cache_write`) 기준으로 라운드 시작 및 새 에이전트 배치 직전에 검사하고 초과 시 `stopReason = "max_tokens"`로 정상 중단(Claude·Codex 모두 지원, `--agent agy`는 시작 시 거부)
  - `max_cost_usd`·`max_tokens`를 설정 지문에서 분리하고 예산 도달 종료 상태의 `--resume` 시 `stopReason`만 초기화해 S0 재실행 없이 예산 증액 재개 지원
- **Diff-Digest 학습 메모리 · train 오라클 복원 · 빌드 실패 통계 (`crates/atlas-harness/src/{patch.rs, gate.rs, ratchet.rs, ledger.rs, memory.rs, context.rs, workspace/round.rs}`)**:
  - `patch::digest(patch)`(최대 400자, 헝크 줄 수 추적으로 `--- `/`+++ ` 본문 라인 오인 방지)를 도입해 v1(`git -c core.quotepath=false diff --cached --no-ext-diff --no-color -U0`)과 v2 로그 행에 선택적 `edit` 요약을 기록하고, v2 빌드 실패 행에도 `changedFiles`·`stats`·`edit`를 기록하며 `CarryOver.diff_stat`에 `edit`을 덧붙여 동일 기각 편집 반복을 차단
  - `project_v2_rows_for_learning` 및 v1 프롬프트 빌더가 holdout 사유 행의 `edit`을 항상 제거해 holdout 정보 유출을 원천 차단하고, `MemoryView::new`는 holdout 역할 필터를 `e.lesson`에만 적용하며 `lesson + edit` 조합으로 중복 제거(기존 `edit` 미포함 프롬프트는 바이트 단위 동일 유지)
  - `ledger::learning_reason`이 train 접두 오라클 불일치(`{train}: expected ... first difference at byte offset ...`)를 `measurement_failed`로 뭉개지 않고 보존해 다음 시도가 정확한 바이트 불일치 위치를 학습하도록 개선
- **v2 `exhausted` 필터링 · 토너먼트 전략 순환 & 문서 동기화 (`crates/atlas-harness/src/{ledger.rs, triage.rs, beam.rs, workspace/adopt.rs, workspace/round.rs}`, `docs/P4-RSI-GUIDE.md`, `docs/skills/repo-atlas/SKILL.md`, `README.md`)**:
  - v2 로그 행에 `fnHash`를 기록하고 `ledger::exhausted`를 v2로 확장(`stack == true` 재적용 행·`fnHash` 없는 구 행 제외, `ParentMap::{parent_fn_key, parent_candidate_key}`로 `--atlas-mode candidates-only` 마이크로·매크로 키 일치)해 `FsWorkspace::queue`가 실제 소진된 함수를 `triage`에서 회피
  - `beam::strategy_for_arm(tournament, arm_index)`로 단일 후보 토너먼트(`group.len() == 1 && beam_width > 1`)에서 `beam::STRATEGIES`를 arm별로 순환 주입하고 `row["strategy"]`에 기록(`beam_width == 1`은 변화 없음)
  - `docs/P4-RSI-GUIDE.md`, `docs/skills/repo-atlas/SKILL.md`, `README.md`를 `v0.12.0` 계약으로 동기화

## v0.11.0 (2026-12-25)

`v0.10.0` `yaml-cpp` 실전 Live RSI Dogfood에서 확인한 6건의 현장 결함(GoogleTest `DISABLED_*` 오기각, 타임아웃 시 0바이트 `agent.log` 및 에이전트 자체 빌드·벤치마크 낭비, S0→slot 1 `ccache` 경로 불일치, `final_verify` clean build 캐시 유출, GCC `[abi:...]` 인제스트 미매핑, 밀봉 `0o555` 후보 슬롯 잔존)을 해소하고, 에이전트 운영·비용 제어(`execution.agent_timeout_seconds`, `rsi.max_cost_usd`, 스트리밍 `agent.log` + 토큰·비용/`$/win` 표출), MCP `--metrics`/`--coverage` 사이드카 자동 연동, `atlas-harness init` v2 스캐폴딩, 그리고 `SKILL.md`·`AGENT-PROMPT.md` 최신화를 통합한 마이너 릴리스. 신규 외부 크레이트 0개, `#![forbid(unsafe_code)]`, `atlas-wasm`의 `lz4_flex`/`postcard` 미포함, `atlas-harness`의 `atlas-cpp` 비의존 경계를 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-coverage/1`, `repo-atlas-metrics/1`, `ABIN` v1, `atlas-harness-progress/1`, `atlas-harness-status/1` **유지**
- **v2 설정 하위 호환성 & 지문 분리**:
  - 신규 선택 필드 2개(`execution.agent_timeout_seconds`, `rsi.max_cost_usd`)는 기본값에서 직렬화 생략(`skip_serializing_if = "Option::is_none"`)되어 미설정 시 `s0_config_sha256`, `agent_config_sha256`, `budgetScope`, `budget.json`, `report.md`, `status`, `progress.jsonl`이 `v0.10.0`과 바이트 단위로 동일하다.
  - 두 필드 모두 `s0_config()`에서 에이전트 지문 범위로 분리되어 `--baseline-only` 완료 후 `--resume`에서 S0 재실행 없이 조정할 수 있다.
  - `rsi.max_cost_usd`는 에이전트가 보고한 USD(예: Claude `stream-json`) 기준으로 새 에이전트 배치 시작 전에만 검사하므로 검증 완료된 승자를 버리지 않는다. USD를 보고하지 않는 `--agent codex`와 함께 설정하면 시작 시 오류로 거부한다.
- **파싱 캐시 (`EXTRACT_VERSION = 1`, `repo-atlas-cpp-cache/28` / `AC28` 유지)**: `v0.10.0`에서 생성한 `.r28` TU/PCH 캐시를 100% 재사용한다.
- **묶은 형식(`packed`)**: 판 **4 유지**(`v0.11.0` 버전 동기화에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.11.0`**으로 동기화

### 주요 변경 사항

- **실전 Dogfood 핵심 수정 (`crates/atlas-harness/src/{test_runner.rs, workspace/exec.rs, workspace/tree.rs, workspace/retry.rs, workspace/round.rs}`, `crates/atlas-cli/src/ingest.rs`)**:
  - **GoogleTest `DISABLED_*` 및 `GTEST_SKIP()` 파싱 수정**: JUnit XML의 `status="notrun" result="suppressed"`(및 구버전 gtest `DISABLED_` 이름 조각)를 `TestStatus::Disabled`로, `result="skipped"`를 `TestStatus::Skip`으로 매핑해 정상 승격이 `TestDiff.errors`로 기각되지 않도록 수정(CTest `status="notrun"`은 `Error` 유지, `Pass -> Disabled`는 회귀 기각 유지)
  - **S0→slot 1 `ccache` 경로 정렬 & `final_verify` `CCACHE_DISABLE=1`**: 후보 동결 소스 경로를 S0와 동일한 `work/<slot>/src`로 통일하고 에이전트 편집 트리를 `work/<slot>/edit-src`로 분리해 out-of-source CMake 빌드에서도 S0→slot 1 직접 캐시 히트를 달성(`yaml-cpp` 실측 47/48 = 97.9%). `build_clean`(`!use_cache`)에 독립 `CCACHE_DISABLE=1`을 주입해 clean build 캐시 유출 차단(일반 빌드의 사용자 ccache 유지)
  - **GCC `[abi:...]` 정규화**: `ingest-profile`의 `scoped_skeleton()`이 `depth == 0`에서 `[abi:cxx11]` 등 GCC ABI 태그를 건너뛰어(`operator[]` 보존) 내부 함수 매핑 누락과 `externalCallees` 유출을 해소
  - **후보 슬롯 자동 정리(`sweep_slots`)**: 매 시도 시작(`take_for_attempt` 직전)과 `optimize()` 종료(정상/오류/조기 중단 모두) 시 carry-over 대상이 아닌 `work/slot-*`를 자동 unseal·삭제(`private/work-host/<slot>` 감사 로그 보존)
- **에이전트 스트리밍·비용/토큰 추적·타임아웃 분리 & 프롬프트 개선 (`crates/atlas-harness/src/{usage.rs, sandbox.rs, workspace/stage_run.rs, workspace/round.rs, workspace.rs, report.rs, status.rs, progress.rs}`)**:
  - `execution.agent_timeout_seconds`로 `Stage::Agent` 시간 제한을 분리하고 `sandbox::run_with_context_to_log`가 8 KiB 청크 단위로 `agent.log`에 실시간 flush해 타임아웃 시에도 부분 stdout/stderr와 부분 토큰을 보존
  - v2 `--agent claude`에 `--output-format stream-json --verbose`, `--agent codex`에 `--json`을 부여하고 `usage::parse_usage`로 Claude `result`(타임아웃 시 `assistant` `message.id` 중복 제거 합산) 및 Codex `turn.completed`(캐시 이중 집계 제외) 토큰·비용을 집계해 `budget.json`(`--resume` 누적 복원), `report.json`/`report.md`(`$/win` 포함), `status`, `progress.jsonl`(`attempt_done` `costUsd`/`tokens`, holdout 정제 유지)에 표출
  - v2 프롬프트 2행에 자체 빌드·테스트·벤치마크 금지 지침을 명시해 `yaml-cpp` 실전 에이전트 턴 타임아웃(3/4 → 0/4) 해소
- **MCP `--metrics`/`--coverage` 사이드카 자동 연동 (`crates/atlas-harness/src/{agent.rs, ratchet.rs, workspace.rs, workspace/round.rs, sandbox.rs}`)**:
  - v2(`Bwrap` `/atlas/{metrics,coverage}.json` 읽기 전용 허용 목록 + `private/` 불변 일반 파일 사본으로 심볼릭 링크·실행 중 원본 변경 차단, `Custom` 직접 경로)와 v1(`ratchet.rs` 절대 경로) 모두에서 `repo-atlas mcp`에 `--metrics`/`--coverage`를 자동 전달하고 `MCP_GUIDE`에 `atlas_hotspots`를 추가
- **`atlas-harness init` 스캐폴딩 & 문서/스킬 동기화 (`crates/atlas-harness/src/{init.rs, main.rs}`, `docs/skills/repo-atlas/SKILL.md`, `docs/AGENT-PROMPT.md`, `docs/P4-RSI-GUIDE.md`)**:
  - `<REPO>`를 읽기 전용으로 점검해 바로 편집 가능한 v2 `atlas-rsi.toml`과 POSIX 스타터 `tools/{build,test,measure}.sh`(Linux `bwrap` userns 실행 불가·미설치 시 `tools/sandbox.sh` 자동 폴백)를 생성하며, CMake `cdb_cmd` + `path_map = ["{tmp}/cdb={build_dir}"]` 및 기존 CDB 절대 경로 + `path_map = ["<abs_repo>={workspace}"]`를 자동 설정하고 쓰기 전 메모리 내 `ConfigV2::diagnostics` 검증 및 기존 대상 파일 전체 덮어쓰기 보호를 수행
  - `docs/skills/repo-atlas/SKILL.md`를 v0.7~v0.11.0 기능 전체로, `docs/AGENT-PROMPT.md`를 11개 MCP 도구 기준으로, `docs/P4-RSI-GUIDE.md`를 `v0.11.0` 계약으로 동기화

## v0.10.0 (2026-12-25)

대형 C/C++ 저장소에서 `atlas-harness` v2의 실행 시간·피크 RAM 병목(스트리밍 트리 복사/해시/동결·조건부 불변 하드링크, `Stage::Build` 공유 컴파일 캐시 `execution.compiler_cache_dir`, `BuildGate` + `mpsc` 완료순 파이프라이닝, 라운드 내 `Arc<Atlas>` 공유 및 비-bwrap 직접 경로)과 RSI 유효 벤치 도달률·최적화 수율 병목(벤치마크 사전 필터 `execution.fast_test`, 빌드·테스트 오류 `CarryOver` 확장 `rsi.carry_over_on_error`, 승격 직후 조기 재프로파일 `rsi.reprofile_on_promote`, `ingest-profile` 외부 리프 Top-3 심볼 `externalCallees` 추출 및 브리프·컨텍스트 노출)을 동시에 해소한 마이너 릴리스. 신규 외부 크레이트 0개, `#![forbid(unsafe_code)]`, `atlas-wasm`의 `lz4_flex`/`postcard` 미포함, `atlas-harness`의 `atlas-cpp` 비의존 경계를 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-coverage/1`, `repo-atlas-metrics/1`, `ABIN` v1 **유지**
- **신규 선택 사이드카 필드 (`deny_unknown_fields` 유지, 비어 있을 때 직렬화 생략)**:
  - `repo-atlas-metrics/1`: `ProfileMetric.externalCallees` (`[{symbol, pct}]`, 최대 3건, `folded`/`perf-script` 입력) 추가
  - `v0.10.0`은 구버전 사이드카를 모두 읽고, `externalCallees`가 비어 있는 파일은 `v0.9.x`도 읽을 수 있다. `externalCallees`가 채워진 사이드카는 `deny_unknown_fields` 때문에 `v0.10.0+` 리더가 필요하다.
- **v2 설정 하위 호환성 & 지문 분리**:
  - 신규 선택 필드 5개(`execution.compiler_cache_dir`, `execution.fast_test`, `rsi.build_concurrency`, `rsi.carry_over_on_error = false`, `rsi.reprofile_on_promote = false`)는 기본값에서 직렬화 생략(`skip_serializing_if`)되어 미설정 시 `s0_config_sha256`, `agent_config_sha256`, `RunFingerprint`, `attempt_stage` 순서가 `v0.9.0`과 바이트 단위로 동일하다.
  - `execution.fast_test`와 `rsi.{build_concurrency, carry_over_on_error, reprofile_on_promote}`는 에이전트 지문 범위에 분리되어 `--baseline-only` 완료 후 `--resume`에서 S0 재실행 없이 활성화할 수 있다(`execution.compiler_cache_dir`는 S0 지문에 포함).
  - `sandbox = "custom"`에서 `--agent claude|codex`(MCP 서버) 사용 시 비-bwrap 에이전트가 `<run_dir>/private/control-bin`과 `<run_dir>/private/snapshots/*/base.json`을 복사 없이 직접 참조하므로 해당 경로의 읽기 전용 접근을 허용해야 한다.
- **파싱 캐시 (`EXTRACT_VERSION = 1`, `repo-atlas-cpp-cache/28` / `AC28` 유지)**: `v0.9.0`에서 생성한 `.r28` TU/PCH 캐시를 100% 재사용한다.
- **묶은 형식(`packed`)**: 판 **4 유지**(`atlas-engine` `ExternalCallee` 및 `v0.10.0` 버전 동기화에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.10.0`**으로 동기화

### 주요 변경 사항

- **스트리밍 트리 복사·해시·동결 & 변경 파일 전용 패치 (`crates/atlas-harness/src/{workspace.rs, workspace/tree.rs, workspace/stage_run.rs, workspace/exec.rs, patch.rs}`)**:
  - `workspace.rs`를 `workspace/{tree.rs, exec.rs, round.rs}`로 분리하고 `scan_shape`·64 KiB 스트리밍 `digest`/`tree_hash`/`hash_shape_and_files`·`seal_tree`·`seal_generated_tree`·`copy_tree_streaming`·`diff_dirs`·`patch::apply_patch_to_dir`를 도입해 대형 저장소 전체 메모리 적재를 제거
  - `work/<slot>/src`와 Windows는 항상 커널 `fs::copy`로 부모 불변성을 보장하고, Unix `Sandbox::Bwrap`의 이미 밀봉된(`0o444 | exec`) 불변 파일에만 `chmod` 없는 조건부 `hard_link`(`fs::copy` 폴백)를 적용; `freeze`는 `(size, mtime)` 스킵 없이 64 KiB 이중 버퍼 스트리밍 비교·NUL 검사를 수행
- **공유 컴파일 캐시(`execution.compiler_cache_dir`) & 벤치마크 사전 필터(`execution.fast_test`) (`crates/atlas-harness/src/{config.rs, workspace.rs, workspace/exec.rs, prepare.rs, cpp.rs, test_runner.rs}`)**:
  - `execution.compiler_cache_dir`를 `Stage::Build`에만 쓰기 가능 마운트하고 `[execution.env]`에 없는 키에 한해 `CCACHE_DIR`, `CCACHE_BASEDIR = <slot work>`, `CCACHE_NOHASHDIR=1`을 주입해 후보 슬롯·라운드 간 `ccache` 재사용을 가속(`final_verify`는 `build_clean`으로 무캐시 검증, `preflight`/`plan --redact`/`prepare` 경로 정규화 연결)
  - `execution.fast_test`로 빌드 직후·벤치마크 전 `{selected_tests_file}`/`{selected_tests_regex}` 또는 고정 스모크 명령을 실행해 깨진 후보를 조기 기각(선택 테스트 없음·24KB 초과 시 자동 스킵, `test_runner::run_detailed_with_output`으로 `exit-code` 출력 tail 보존)
- **라운드 파이프라이닝·오류 `CarryOver`·조기 재프로파일 (`crates/atlas-harness/src/{workspace/round.rs, workspace/retry.rs, agent.rs, ledger.rs}`)**:
  - 무의존 `BuildGate`(`rsi.build_concurrency` 상한 + `acquire_bench` 벤치마크 배타성)와 `mpsc` 완료순 파이프라이닝 도입(작업 순서 `pending_rejects` 버퍼·`Pass.arm_index` 타이브레이크·단일 스레드 `Clock::save`로 결정론 유지), 라운드 내 `Arc<Atlas>` 1회 공유 및 비-bwrap 에이전트 직접 경로 전달
  - `rsi.carry_over_on_error = true`(`max_attempts >= 2`)로 빌드·`fast_test`·`tests` 오류 시 새 클린 슬롯(빈 `build`)에서 직전 `frozen-src` 편집과 오류 상세(최대 2,000바이트)를 이어받아 복구(`timeout`·`freeze` 위반·`reapply` 제외, `ledger::learning_reason`으로 holdout 노출 차단 및 `FAST_TEST_FAIL_PREFIX` 오분류 방지)
  - `rsi.reprofile_on_promote = true`로 프로파일 설정 실행에서 그룹 승격 시 구 그룹을 건너뛰고 즉시 다음 라운드로 넘어가 새 바이너리로 재프로파일 + `ProfileDiff` 계산(크래시 후 `--resume` 호환, 프로파일 미설정 시 no-op)
- **외부 리프 Top-3 소비처(`externalCallees`) 추출 & 브리프/컨텍스트 노출 (`crates/atlas-engine/src/{sidecar.rs, lib.rs}`, `crates/atlas-cli/src/ingest.rs`, `crates/atlas-harness/src/{triage.rs, context.rs}`)**:
  - `ingest-profile`(`folded`/`perf-script`)에서 `Unmapped` 외부 리프 심볼을 정규화(템플릿 축약, 최대 120B UTF-8 안전 절단)해 다중 입력 평균 뒤 호출자별 Top-3 `externalCallees`를 기록(`Ambiguous` 비귀속, `c.pct <= externalSelfPct`)하고 `triage --brief`의 `evidence`와 에이전트 프롬프트에 `(via ...)`로 표시

## v0.9.0 (2026-12-25)

대규모 C/C++ 색인·운영 진단 도구(`cache stats|verify|inspect`, `cdb audit --semantic --sample-by-config`, `build --progress-jsonl`, `atlas-harness status`, 외부 커버리지·`tests: 0` 5종 분해)와 RSI 진단·리포트 고도화(외부 리프 호출자 `externalSelfPct` 승격·DHAT churn 분리, v1/v2 누적 2단계 retry, `instructions` 프로브/폴백, A/B `min..max` 범위 및 v2 리포트 표)를 통합한 마이너 릴리스. 신규 외부 크레이트 0개, `#![forbid(unsafe_code)]`, `atlas-wasm`의 `lz4_flex`/`postcard` 미포함, `atlas-harness`의 `atlas-cpp` 비의존 경계를 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-coverage/1`, `repo-atlas-metrics/1`, `ABIN` v1 **유지**
- **신규 선택 사이드카 필드 (`deny_unknown_fields` 유지, 비어 있을 때 직렬화 생략)**:
  - `repo-atlas-coverage/1`: `observedFiles`, `unmappedFiles`(`unmappedFiles ⊆ observedFiles`), `measuredZeroSymbols`, `tests[].mappedFiles`, `stats.{ambiguousRecords, ambiguousSample}` 추가
  - `repo-atlas-metrics/1`: `ProfileMetric.externalSelfPct` 추가
  - `v0.9.0`은 구버전 사이드카를 모두 읽고, 신규 필드가 비어 있는 파일은 `v0.8.x`도 읽을 수 있다. 신규 필드가 채워진 파일은 `v0.9.0+` 리더가 필요하다.
- **신규 진행·상태 스키마**: `repo-atlas-progress/1`(`repo-atlas build --progress-jsonl`), `atlas-harness-progress/1`(`atlas-harness run --progress-jsonl`), `atlas-harness-status/1`(`atlas-harness status --format json`) 추가
- **파싱 캐시 (`EXTRACT_VERSION = 1`, `repo-atlas-cpp-cache/28` / `AC28` 유지)**:
  - `v0.8.0`에서 만든 기존 `.r28` TU/PCH 캐시는 재사용된다(포워드 `-Xpreprocessor`/`-Xclang` 강제 인클루드·전처리기 환경 변수·새도잉 감시 확장 대상 TU는 `search_shadow_v2` / `forwarded_forced_inc_v1` 키 태그로 정확하게 분리 무효화).
- **묶은 형식(`packed`)**: 판 **4 유지**(`v0.9.0` 버전 동기화에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.9.0`**으로 동기화

### 주요 변경 사항

- **읽기 전용 C++ 캐시 진단 (`repo-atlas cache stats | verify | inspect`, `crates/atlas-cpp/src/{cache,cache_ops,pch/store,parse/*}.rs`, `crates/atlas-cli/src/cache_cmd.rs`)**:
  - `cache stats`·`cache verify [--deep]`(완전 오프라인·`libclang` 미로드, 고아 `.pch` 통계, 절대 오프셋 프레임·LZ4/postcard `StoredIr` 무결성 검증, 손상 exit `1` vs I/O·심볼릭 링크·권한 오류 exit `2` 분리) 및 `cache inspect`(기존 CDB·File API 읽기 전용 로드, `Hit`/`DepModified`/`Shadowed`/`ErrorCachedExcluded` 등 미스 원인 및 구 salt 요약) 추가
  - Clang 18 헤더 검색 순서(`-iquote`, `-I`, `-isystem`, `-resource-dir`, 타깃 sysroot, `-idirafter`, `CPATH`/`C_INCLUDE_PATH`/`CPLUS_INCLUDE_PATH`/`INCLUDE`), `-include`/`-imacros` 강제 인클루드, 에페메랄 격리 작업 디렉터리(`EmptyWorkDir`), `#include_next` 및 `#if`/`#elif` `__has_include` 섀도잉 감시 정밀화
- **컴파일 DB 정적·의미 감사 (`repo-atlas cdb audit --semantic --sample-by-config`, `crates/atlas-cpp/src/cdb.rs`, `crates/atlas-cli/src/cdb.rs`)**:
  - 기존 `cdb audit` JSON 출력과 exit `0` 호환을 유지하면서 `--semantic`, `--sample-by-config <N>`, `--max-samples <N>`으로 컴파일 설정 그룹별 아웃오브프로세스 크래시 격리 시험 파싱 추가
  - 6대 CDB 함정(`whitespace_macro`, `shell_quote`, `non_source_input`, `lang_std_mismatch`, `resource_header_collision`, `openmp_issue`)을 정밀 분류하며 정상 `-DMSG="a b"`, `-x c++ a.c -std=gnu++17`, 오류 없는 `-fopenmp` 오탐 제거
- **실시간 진행 JSONL & 읽기 전용 하네스 상태 조회 (`crates/atlas-cpp/src/{progress,build,worker,pch/mod,shard_gather,history}.rs`, `crates/atlas-cli/src/{run_build,cpp_build,script_build,output_guard}.rs`, `crates/atlas-harness/src/{progress,status}.rs`)**:
  - `repo-atlas build --progress-jsonl <PATH>`로 모든 언어·`--shard`·`--shard-queue`·`--pch-warm`·히스토리 빌드의 단계·파싱·PCH·종료 이벤트를 실시간 JSONL로 기록(기존 stderr 불변, 기존 비-progress 원본/0바이트 파일 및 외부 입력 경로 덮어쓰기 차단)
  - `atlas-harness run --progress-jsonl <PATH>`(신규 파일 보호·`--resume` `runId` 검증·holdout 비노출)와 완전 읽기 전용 `atlas-harness status <PATH> [--run <ID>] [--format text|json]`(`completed`/`partial_s0`/`failed_s0`/`in_progress_s0`/`in_progress_rsi`/`in_progress_legacy`, `finalizing` 단계 및 `unrecordedSlots` 표기) 추가
- **외부 커버리지(`lcov`·`file_map`) & `tests: 0` 5종 분해 (`crates/atlas-engine/src/{sidecar,tests_for,impact}.rs`, `crates/atlas-cli/src/{ingest,mcp/tools/impact}.rs`, `crates/atlas-harness/src/{triage,context,workspace/adopt}.rs`)**:
  - `ingest-coverage --format lcov`(`TN:`/`SF:`/`FNDA:`/`DA:`)와 Generic JSON 파일 매핑(`mappedFiles`, `source: "file_map"`) 추가. `file_map`은 목록·집계에 표시하되 실행 게이트(`Pack.tests`), `impact`의 `no_tests`(+15점) 해제, `Confidence::High` 승격에서 엄격히 분리
  - 테스트 0건 사유를 `measured_zero`/`out_of_scope`/`unmapped`/`no_coverage`/`none` 5종(`ZeroTestsReason`)으로 결정적 분해해 `tests_for`·`impact`·MCP·`triage`에 연결하고, `atlas-harness` `--coverage`·`rsi.coverage` 지문·`plan --redact`·`ParentMap::coverage` 연동
- **외부 리프 호출자 귀속·DHAT churn 분리·누적 2단계 retry·`instructions` 프로브·리포트 고도화 (`crates/atlas-cli/src/ingest.rs`, `crates/atlas-harness/src/{triage,macro_plan,context,measure,ledger,ratchet,workspace,workspace/retry,report}.rs`)**:
  - `folded`/`perf-script`의 `Unmapped` 리프를 최초 매핑 호출자의 `externalSelfPct`로 승격(`Ambiguous` 비승격, 조상 `totalPct` 보존, 합계 `<= 100%`)하고 `triage`/`macro_plan`/`context`에 연동; DHAT `peak_live_pct == 0 && alloc_pct > 0` 순수 churn 함수를 별도 티어·시드 구제 및 `ProfileDiff` 표시로 분리
  - v1 재시도 프롬프트에 `staged_diff_shortstat()` 첨부, v2에서 train 미달·holdout 통과(Stage 2b) 시 직전 변경 위에서 시작하는 누적 2단계 retry(`CarryOver`) 구현(holdout 비노출, 실패·승격·`--resume` 시 깨끗이 재시작)
  - Unix 기본 `hyperfine --metrics instructions` 실행 시 명시적 미지원 stderr에 한해 1회 `wall` 폴백(`Some(Instructions)` 잠금 후에는 strict 유지), A/B 페어별 `minSpeedupPct`/`maxSpeedupPct`/`minRssReductionPct`/`maxRssReductionPct` 산출, v1 라운드 요약 및 v2 후보·워크로드·최종 검증·메모리 요약 Markdown 리포트 보강

## v0.8.0 (2026-12-24)

RSI 후보 지능·단계별 S0 실행·교차 실행 장기 학습 메모리·워크로드별 목표 세분화(Phase 2)와 대형 C/C++ 현장 피드백 5건(F1–F5: 버전 독립 캐시 키·`cache prune`, `--atlas` 부분 캐시 재사용/`candidates-only`, 새 파일 기각 사유/`new_files = "discard"`, `ingest-profile` 한정자 매칭·모호 집계, `test_format = "exit-code"`)을 통합한 마이너 릴리스. 신규 외부 크레이트 0개, `#![forbid(unsafe_code)]`, `atlas-wasm`의 `lz4_flex`/`postcard` 미포함, `atlas-harness`의 `atlas-cpp` 비의존 경계를 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-coverage/1`, `ABIN` v1 **유지**
- **`repo-atlas-metrics/1` 선택 통계 필드 추가 (`MetricsIngestStats`)**: `ambiguousRecords`·`ambiguousSample` 추가(0/빈 배열 시 직렬화 생략). `v0.8.0`은 구버전 사이드카를 모두 읽고, `ambiguousRecords == 0`인 파일은 `v0.7.x`도 읽을 수 있다. `ambiguousRecords > 0`인 파일은 `deny_unknown_fields` 때문에 `v0.8.0+` 리더가 필요하다.
- **신규 선택 보고서 필드**: C/C++ `build --report` JSON `cache`에 선택 필드 `obsoleteEntries` 추가(0일 때 생략)
- **파싱 캐시 1회 전환 (`EXTRACT_VERSION = 1`, `repo-atlas-cpp-cache/28` / `AC28` 유지)**:
  - 캐시 키에서 실행 파일 바이너리 해시(`current_exe()`)를 제거하고 `EXTRACT_VERSION` + `FORMAT` + `libclang` 버전 + ABI를 사용한다. TU 경로는 `<2hex>/<salt16>-<64hex>.r28`, PCH 매니페스트는 `<salt16>-<group>-<lookup>.json`으로 저장한다.
  - **`v0.7.x` 이하 캐시는 `v0.8.0` 첫 실행에서 1회 전환**되며(기존 `--shard-queue`는 새 큐 디렉터리, 구 `SG01` 샤드 파일은 재생성 필요), **`v0.8.0` 이후 버전 업그레이드에서는 `EXTRACT_VERSION`/`FORMAT`/`libclang`/ABI가 같은 한 캐시를 100% 재사용**한다. 구 항목은 `repo-atlas cache prune`으로 안전하게 정리할 수 있다.
- **묶은 형식(`packed`)**: 판 **4 유지**(`atlas-engine` 변경에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.8.0`**로 동기화

### 주요 변경 사항

- **[F1] 버전 독립 C++ 캐시 키 & 안전한 `repo-atlas cache prune` (`crates/atlas-cpp/src/{cache,pch/store,report,build,history}.rs`, `crates/atlas-cli/src/cache_cmd.rs`)**:
  - `EXTRACT_VERSION = 1` 도입으로 패치·마이너 업그레이드 시 대형 저장소 캐시 전체 무효화 제거. `Cache::open()`을 완전 읽기 전용(디렉터리·파일 무생성)으로 전환하고, `.cache-meta.json`의 `"schema": "repo-atlas-cpp-cache-meta/1"` 소유권 검사와 구 캐시 관찰 안내(`obsoleteEntries` 및 히스토리 합산) 추가
  - `repo-atlas cache prune [--cache-dir <DIR>] [--dry-run] [--all] [--format text|json]` 추가: 심볼릭 링크 비추적(기본 부모 포함), 미래 포맷(`.r29+`)·타 `libclang` 캐시·사용자 파일·진행 중 `.tmp.<pid>.<n>`·기본 모드 `.pch` 보존 및 `--all` 사전 양쪽 디렉터리 검증
- **[F4] `ingest-profile` 정확도 수정 & 다중 `--root` / `--root-if-stacks` (`crates/atlas-cli/src/ingest.rs`, `crates/atlas-engine/src/sidecar.rs`)**:
  - 한정 이름(`::` 포함 및 `(anonymous namespace)::`)의 끝부분 `tail` 폴백을 원천 제거해 외부 라이브러리(`std::_Rb_tree<...>::find` 등)의 오귀속 차단
  - `resolve_file_line` 동률 후보 유지 + `Locator.object`(DSO) 및 파일 경로 축소 + 3-way `tally_outcome`(`Mapped`/`Unmapped`/`Ambiguous`)으로 동명 `static`·오버로드 모호 후보의 중복 배분(합계 >100%) 제거, 보상 합산 및 정규화 백분율 최종 반올림 보정(`<= 100.0_f64.next_up()`) 적용
  - 반복 가능한 `--root`와 콜스택이 있는 입력에만 적용되는 `--root-if-stacks` 추가
- **[F2] `--atlas` 불일치 비교표·`partial` 캐시 재사용·`candidates-only` (`crates/atlas-harness/src/workspace/{adopt,mod}.rs`)**:
  - 조기 반환 전 전체 비교(`snapshot.id`, `compileConfig.units` 멀티셋, `fileHashes`)를 수집해 stderr 표와 `baseline-summary.json["atlasAdopt"]`에 기록
  - `--atlas-mode strict|partial|candidates-only` 및 `--atlas-strip-prefix` 추가: `partial`은 공유 `.r28` 정상 캐시(`cache_errors=false`)를 활용해 S0 전체를 정확 재조립하고, `candidates-only`는 양방향 `ParentMap`으로 시드·메트릭·강등·후보를 `parent/base.json` 유일 함수에 매핑
- **[F3/F5] 새 파일 기각 사유/`new_files = "discard"` & `test_format = "exit-code"` (`crates/atlas-harness/src/{workspace/stage_run,test_runner,config}.rs`)**:
  - `freeze()` 기각 사유에 변경 종류와 경로(최대 5개 + 총 건수, 예: `created: src/main.c.probe`)를 명시하고, `[workspace] new_files = "discard"` 설정 시 에이전트가 만든 신규 일반 파일(심볼릭 링크 비추적)과 빈 신규 폴더만 삭제 후 재판정(실패 경로도 `discardedFiles` 기록)
  - 명시적 `execution.test_format = "exit-code"` 허용(`0`=Pass, 비0=Fail, timeout/signal=`RunnerError`, 기존 S0 대비 회귀 판정 유지) 및 `run_detailed`로 실제 `testExitCode` 보존
- **부분 S0 5단계 실행·비용 예측·장기 RSI 학습 메모리·목표 세분화·정적 지능 (`crates/atlas-engine/src/{hotspots,smells}.rs`, `crates/atlas-harness/src/{cost_plan,memory,ledger,measure,beam,gate,triage,context,ratchet,workspace/*}.rs`)**:
  - `--index-only`/`--build-only`/`--test-only`/`--benchmark-only`/`--baseline-only` 단계별 실행·멱등 재개(`s0-progress.json`, `build_dir_tree_sha256` + `test_added_build_files`, `current.json` 단일 확정, `Clock` 비중복)와 `plan`의 `costEstimate`(`--atlas`, `--cost-profile`, 디스크 여유 공간 진단) 추가
  - v2 train 선측정·holdout 완전 분리·과거 `v0.7.0` 로그 train 투영, OS `File::lock` 기반 교차 실행 `rsi-memory.jsonl` + `memory-snapshot.json` + 2회 실패 강등/`--retry-memory`, 워크로드별 `weight`/`objective` 5단계 전파 + 가중 평균 `beam` 점수, `--workload` 필터, 다중 `profile.roots` + 구 `control-bin` 기능 프로브 추가
  - `atlas-engine` 정적 패턴(`#pragma omp critical`, `std::filesystem::*`/`std::regex`/`Regex::new`/`realpath`/`unzOpen`, 섀도잉 인식 `reserve` 억제), 9번째 스멜 `redundant_call`(직접 호출·`CallSite` 행/열·반환형 제외·MCP 9종 동기화), CLI/RSI 통합 랭킹, `triage --brief`/`--format markdown`, `context.rs` 대상 시작부+브리프+메모리 교훈 예산 배분 추가

## v0.7.0 (2026-12-24)

대규모 상용 C/C++ 분산 인덱싱(불변 비용 프로파일·결정적 `--shard-by cost|block`·공유 FS 동적 큐 `--shard-queue`·`SG01` 분산 부분 병합·`--estimate`·PCH 실효성 리포트)과 대형 아틀라스 고속 질의(`ABIN` v1 무손실 섹션 시크 바이너리 캐시·스키마 검증 선택 스트리밍·MCP 대형 인덱스 최적화)를 일괄 도입한 마이너 릴리스. 신규 외부 크레이트 0개, `#![forbid(unsafe_code)]`, `atlas-wasm`의 `lz4_flex`/`postcard` 미포함, `atlas-harness`의 `atlas-cpp` 비의존 경계를 그대로 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` **유지**
- **신규 선택 보고서 필드**: C/C++ `build --report` JSON에 선택 필드 `pch` (`PchStats`: 그룹·빌드·적중·소비 TU·재시도·실패 사유·`inefficient` 판정) 추가 — 미사용 시 생략(`skip_serializing_if = "Option::is_none"`)
- **신규 선택 아티팩트 형식**:
  - 비용 프로파일(`repo-atlas-cost/1`): `--cost-profile-out` / `--cost-profile`
  - 동적 큐 계획(`repo-atlas-queue/1`): `--shard-queue <DIR>/plan.json`
  - 분산 부분 수집(`SG01` v1): `--shard-gather-out <FILE>` / `--merge-shards <FILE...>` (`postcard` + `lz4_flex`, `cdb_context_hash` 및 내부 인덱스 전수 검증)
  - 바이너리 아틀라스 캐시(`ABIN` v1, 매직 `ABIN\x01\x00`): `$XDG_CACHE_HOME/repo-atlas/atlas-bin/<sha256>.abin` 자동 캐시 및 `--bin-cache`/`--no-bin-cache` 제어
- **파싱 캐시**: `repo-atlas-cpp-cache/28` (`.r28` / `AC28`) **유지** (`v0.6.1` 캐시와 100% 호환)
- **묶은 형식(`packed`)**: 판 **4 유지**(`atlas-model` 변경에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.7.0`**로 동기화

### 주요 변경 사항

- **비용 기반 결정적 샤딩·공유 FS 동적 워크 큐·사전 추정 (`crates/atlas-cpp/src/{cost,queue,build}.rs`, `crates/atlas-cli/src/{args,run_build,cpp_build}.rs`)**:
  - 다중 변형 안전 키(`rel\0dir\0args_hash`) 기반 불변 비용 프로파일(`--cost-profile`, `--cost-profile-out`, `<ROOT>` 경로 정규화) 추가. `--shard-by cost`(LPT)와 `--shard-by block`(Painter's Partition)은 실시간 캐시나 현재 디스크 소스 변경에 흔들리지 않고 결정적으로 배정 경계를 고정
  - 공유 FS 동적 큐 `--shard-queue <DIR>`(명시적 `--cache-dir` 필수) 추가: `plan.lock` double-check 단일 게시, `claims/<idx>.claim` 독점 선점 + `.r28` `RawTu::decode()` payload 재검증 단일 진실원, 오프라인 중단 복구용 `--reclaim-claims` 지원
  - `repo-atlas build --estimate` 추가: 출력 파일 예약·강제 `libclang` 초기화 전에 CDB 선택 TU 수, 전역 `skip_ir`, 휴리스틱 비용 분포, 선택적 `.r28` 메타 적중 추정(`cacheProbe: "probed" | "unprobed"`)을 즉시 산출
- **분산 샤드 부분 병합(`SG01`), `--report` 캐시 이중 디코드 제거 및 PCH 실효성 리포트 (`crates/atlas-cpp/src/{shard_gather,cache,worker,gather,merge,report,pch/*}.rs`)**:
  - `--shard K/N --shard-by block --shard-gather-out <FILE>` → `--merge-shards <FILE...>`로 분산 샤드의 로컬 `Gather` 상태를 `SG01`로 저장·스트리밍 병합하며, `atlas-data.json`과 `--diagnostics-out` JSONL이 단일 빌드와 바이트 단위로 일치. `cdb_context_hash`·구간 비중첩·내부 인덱스 전수 검증 및 stale 헤더/요구 누락 구간 자동 재수집 지원
  - `--report` 커버리지 수집 시 캐시 적중 TU의 이중 디코드를 제거하고, 전역 TU별 파싱 시간·적중/저장 `variant_id`를 모든 경로(IPC·인프로세스·PCH 재시도)에서 회수
  - 영구 PCH `Store::hit` 판정을 `Hit`/`Missing`/`Corrupt`/`StaleDep`/`Shadowed`로 분기하고, `answer_pch_build` 오류 원인을 `PchFailReason`으로 보존하며, 다중 배치 통합 `BuildReport.pch`(`PchStats`) 및 `--pch-warm` 단독 그룹 스킵 지원
- **`ABIN` v1 바이너리 캐시, 스키마 검증 선택 스트리밍 및 MCP·`update`·`harness` 고속화 (`crates/atlas-model/src/{binary,header,schema,callgraph,validate/file}.rs`, `crates/atlas-cli/src/{format,cdb,ingest,gate,update,mcp/*}.rs`, `crates/atlas-harness/src/{main,ratchet,export}.rs`)**:
  - `atlas-model` 선택 피처 `binary`(`lz4_flex`, `atlas-wasm` 미포함)로 `Header`/`Graph`/`Refs`/`Code`(`CODE_CHUNK=256`) 4-섹션 무손실 `ABIN` v1 형식 구현. 원본 JSON 전체 SHA-256·길이·버전·섹션 해시 검증으로 동일 `mtime`/`len` 교체와 심볼릭 링크 재지정을 안전하게 무효화하고, `gate`·`cdb slice`·`ingest`는 `Header+Graph`만 로드(126.4 MiB 합성 C++ 아틀라스 기준 `ABIN` 3.3 MiB, `gate` 1.98× 단축·RSS 46% 절감)
  - `read_graph`(`diff-data` 경로)는 JSON 파일에 대해 저메모리 스트리밍 `CallGraph::read`를 유지하고 명시적 `.abin` 입력만 섹션 로드하며, 단일 오픈으로 Windows named pipe 포함 파이프 입력을 안전하게 처리
  - 공용 헤더 리더(`atlas_model::header`)와 스키마 검증 `SkipRefIndex`/`SkipTestDelta` visitor + RAII Drop 가드 도입. `update`의 `.abin` 입력 및 `--no-code` 조기 상속·불일치 거부·중복 키 힌트 복구, `atlas-harness`의 `.abin` 전체 검증 및 stage-first 아틀라스 내보내기(`StagedTemp`) 적용
  - MCP `reload`의 내용 해시 기반 변경 감지 및 `ABIN` 가속, `atlas_graph_diff` 256MiB 상한 제거(`compare_graphs` 통합), `atlas_trace` 세션 `OnceCell` 인덱스(`by_symbol`/`by_name`/`overriders_by_base`) 추가

## v0.6.1 (2026-12-24)

`v0.6.0` 전수 도그푸딩·버그 헌팅 및 독립 Codex 검수에서 확정된 **24건(`MUST FIX` High 8건 + Medium 16건)**과 최종 diff 검수 보강 사항을 일괄 수정한 안정화·보안·정확도 패치 릴리스. 신규 외부 크레이트 없이 `#![forbid(unsafe_code)]`와 기존 스키마 호환성을 그대로 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` **유지**
- **파싱 캐시**: `repo-atlas-cpp-cache/28`으로 판 올림(`.r28` / `AC28`). `VariantMeta`와 영구 PCH `Manifest`에 상위 우선순위 헤더 섀도잉 감시 경로(`shadow_paths`)를 저장해 헤더 추가·교체 시 TU 캐시와 영구 PCH 모두 정확히 무효화함(기존 `.r27` 캐시는 자동 무시되고 재생성됨). 기본 캐시 경로(`--cache-dir` 미지정 시)는 사용자 전용 비공개 디렉터리(`$XDG_CACHE_HOME/repo-atlas/cpp-cache` → `$HOME/.cache/repo-atlas/cpp-cache`, Unix `0700`) 아래에 배치해 형제 PCH 저장소(`cpp-cache-pch`)까지 함께 보호함
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/src/app/graph.ts` 수정 및 `atlas-engine` 변경에 맞춰 `viewer/dist/{app.js,atlas.wasm}` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.6.1`**로 동기화

### 주요 변경 사항

- **C/C++ 캐시·PCH 정확도 및 히스토리 재매핑 강화 (`crates/atlas-cpp/src/{cache,history,parse/*,compdb/*,pch/*}.rs`)**:
  - 캐시 항목과 영구 PCH 임시 파일을 `OpenOptions::create_new(true)`로 독점 생성해 병렬 워커 간 충돌 시 타 워커 파일 절단·삭제를 차단하고, `--cache-dir` 미지정 시 `Cache::open_default()`로 비공개 부모 디렉터리(`0700`) 아래에 캐시와 PCH를 함께 배치
  - `--fast-pch`가 Clang 우선순위(`-iquote` → `-I` → `CPATH` → 명시적 `-isystem` → `C_INCLUDE_PATH`/`CPLUS_INCLUDE_PATH` → `-isystem-after`/`-idirafter`, 상대 환경 경로는 프로세스 cwd 기준 통일)와 `__*` 매크로를 인식하고, 순서가 앞선 미해석 `#include` 뒤에서 개방 매크로를 테스트하는 헤더를 클러스터에서 제외하며 `-D`/`-U` 순서를 보존
  - TU 캐시(`AC28`)와 영구 PCH 매니페스트에 `shadow_paths`를 기록해 상위 검색 루트·기본 시스템 헤더 경로·계산 `#include` 위치에 새 헤더가 추가되면 즉시 무효화하고, 외부 `--include-root` 파일의 `exclude` 변경도 `excluded_deps`에 반영
  - `history` CDB 재매핑의 비경계 부분문자열 치환을 제거해 인자·`=path` 옵션·`command` 문자열·내부/외부 심볼릭 링크를 최장 접두어 경계 기준으로 안전하게 매핑하고, Git 추적 디렉터리(`git ls-files -z`)가 아닌 실제 미추적 빌드 폴더만 보존. `-isystem-after`와 `-object-file-name=` 파싱 정렬
- **`atlas-harness` 샌드박스·`prepare`/`plan`·게이트 강화 (`crates/atlas-harness/src/{prepare,workspace,sandbox,cdb_remap,gate}.rs`, `crates/atlas-common/src/cdb_path.rs`)**:
  - `prepare`와 `plan`이 상대 `state_root`를 정규화(`config::normalized`)해 다른 작업 디렉터리에서도 생성된 설정의 `plan --full --check-execution`이 정상 통과하도록 수정
  - 명시적 `--corpus`가 원본 저장소·`prepared_dir` 루트·`state_root`/`runs`/`private`·`$HOME`·P4 자격증명 파일(`.p4tickets`/`.P4TICKETS` 등)과 겹치면 차단하고 `prepared` 하위 정상 디렉터리는 허용
  - `@response` 파일(중첩 포함) 확장 시 읽기 전 호출 문맥별 허용 루트(정적 CDB vs 생성 CDB 슬롯 경계)를 검증해 원본 작업공간이나 외부 경로 이탈을 차단
  - `Baseline::Have`의 `plan --full --check-execution`이 슬롯에 실제 복사되는 파일·디렉터리 집합 기준으로 명령과 정적 `cwd`를 검사하고, `cdb_remap`의 `-isystem-after`/`-object-file-name=` 처리 정렬
  - v1 `--bench-cmd` 숫자 파싱이 음수·선행 소수점(`.5ms`)·지수 표기(`1e3`)를 정확히 읽고, `0 → 0`(`NaN`) 및 비양수/비유한 측정값(hyperfine median·RSS 포함)이 게이트를 통과하지 못하도록 차단
- **CLI·TUI·MCP·히스토리·스크립트 빌드 하드닝 (`crates/atlas-cli/src/{format,ingest,script_build,cpp_build,update,mcp/tools/*}.rs`, `crates/atlas-common/src/history.rs`)**:
  - TUI `o` HTML 열기를 Windows에서 `cmd /C start` 대신 `explorer.exe` 직접 실행(`CreateProcessW`)으로 전환하고, 사용자 전용 비공개 디렉터리(`0700`) 아래 고정 파일명(`0600`, `create_new`, 심볼릭 링크·권한 검증, 이전 세션 정리)으로 기록해 셸 메타문자 주입과 공유 임시 디렉터리 노출을 차단
  - MCP 페이지네이션 도구 8종의 `limit: 0`을 `InvalidParams`로 거부하고 JSON 스키마를 `"minimum": 1`로 일치시킴
  - Git `--numstat` C-인용 경로(`\303\251`, 이름 변경 대상 포함)를 `unquote_git_path`로 공통 복원, `ingest-profile`에서 `--out`이 `<atlas>`나 `--input` 원본을 덮어쓰는 경우 종료 코드 2로 차단
  - `script_build.rs`(Tcl·TS/JS·Go·Python)에서 `atlas.toml`의 `[[commands]]`·`[policy]`·`[[couplings]]`·`[ui]`가 일관되게 반영되도록 연결
- **다중 언어 추출기·엔진·뷰어·데스크톱 수정 (`crates/atlas-{extract,go,ts,py,engine,tui}`, `viewer/`, `desktop/`)**:
  - Rust 추출기의 비ASCII UTF-8 문자 경계 슬라이싱 패닉 제거, `--features dep/feat` 선택적 워크스페이스 의존성 및 `[repo].version` 반영; Go 추출기의 파일·디렉터리·`go.mod` 읽기 오류 결정적 경고 출력; TS/JS 동명 stem 및 Python `foo.py`/`foo/__init__.py` 모듈 충돌 분리
  - `atlas-engine` diff에서 엣지 `kind` 변경 감지, `graph_diff` 호출 지점(`sites`) 메타데이터 변경 감지, `delta`의 Base-only 테스트 동기화 및 평탄화 시 `since` 정리; TUI에서 커맨드가 0개인 커밋으로 이동 시 패닉 대신 상태줄 안내 표시
  - 뷰어 SVG 맵·미니맵 `data-id` 속성 이스케이프(`esc()`), 데스크톱 앱 `POST /open-path` 라우트 및 입력창 제거와 모든 자체 응답에 `Content-Security-Policy` 헤더 직접 부착

## v0.6.0 (2026-12-23)

대규모 상용 C/C++ Perforce Sparse Client 프로젝트(5,500+ TU, 2,400+ 외부 심볼릭 링크) 실사용 평가에서 확인된 P0 블로커 3건(샌드박스 `/etc/alternatives` 절대 심볼릭 링크 불일치 및 실행 오류 유실, 기존 오류 vs 신규 오류 품질 게이트, `atlas-harness prepare` Prepared Workspace 자동화)과 즉효 개선 3건(`--diagnostics-out` 전수 JSONL·보고서 경량화, `repo-atlas migrate`·레거시 `0.5.3` 채택, `triage` `nested_loop` 편중·`Round::agent()` 프로파일 전달 누락)을 일괄 반영한 마이너 릴리스. 신규 외부 크레이트 없이(`toml` `display` 기능만 활성화) `#![forbid(unsafe_code)]`와 `atlas-harness`의 `atlas-cpp` 비의존 경계를 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` **유지**
- **파싱 캐시**: `repo-atlas-cpp-cache/27`으로 판 올림(`.r27` / `AC27`). `DiagRecord`(파일·줄·열·심각도·카테고리·메시지)를 저장해 캐시 적중 시에도 `--diagnostics-out` 전수 출력을 지원함(오류가 없는 정상 TU는 빈 벡터 1바이트 오버헤드만 추가; 기존 `.r26` 캐시는 자동 무시되고 재생성됨)
- **묶은 형식(`packed`)**: 판 **4 유지**(`atlas-engine` `hotspots` 변경에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.6.0`**으로 동기화
- **기존 실패 TU 허용 최소 제어 바이너리**: `atlas-harness`에서 기존 `failed` TU를 유지한 채 `update`를 통과시키려면 `--control-bin` `0.6.0+` 필요(구버전 제어 바이너리는 기존 호환 경로로 동작)

### 주요 변경 사항

- **샌드박스 실행 경로 정합성, `--redact` 보호 및 실행 오류 보존 (`crates/atlas-harness/src/{sandbox,workspace,test_runner,measure}.rs`)**:
  - `SYSTEM`에 `/etc/pki` 추가, `invoke()`가 `SYSTEM`/`ro_paths`/기존 마운트에 포함된 절대경로 실행 파일(`/usr/bin/python3 -> /etc/alternatives/python3` 등)에 중복 `--ro-bind`를 생성하지 않도록 수정(`sandbox::needs_auto_bind`)
  - 최종 `bwrap()` 마운트와 `plan --check-execution`(가상 슬롯 프리뷰 마운트, `gen_cmd`·`extra_check`·`profile` 포함)이 실행 파일·심볼릭 링크·`#!` shebang(`env`/`env -S` 포함)을 동일 `MountTable` 기준으로 검증하며, `SandboxError`의 `reason`/`fix`는 정적 문구로 두고 경로는 구조화 `path`/`evidence`에만 담아 `--redact` 경로 유출을 차단
  - `fingerprint()`가 단계별 실제 정책(`Test`/`Measure`/`Compare`)을 사용하도록 수정하고, `test_runner`·`measure`·`workspace`의 모든 실패·타임아웃·산출물 누락 경로에 종료 코드와 끝부분 4,000자 `stderr`/`stdout`을 보존(`baseline-summary.json` `failedDetail` 포함)
- **기존 오류 vs 신규 오류 품질 게이트 (`crates/atlas-cli/src/{gate,update}.rs`, `crates/atlas-harness/src/{cdb_remap,workspace,cpp,gate,ratchet,beam}.rs`)**:
  - `repo-atlas gate --prev-report <PATH> --max-new-unit-errors <N> --max-new-failed-units <N>` 추가. TU 경로별 구성 멀티셋 차분으로 기존 `failed`/`error`는 허용하고 신규 악화(`ok -> error`, `error -> failed`, 동일 파일 다중 구성 신규 오류)만 정확히 차단
  - `repo-atlas update --base-report`가 기존 `failed` TU 유지 및 경량 `coverage.json` 입력을 지원하며, `atlas-harness` v1(`run_state/{s0-report.json,parent-report.json}` 승격 시 갱신·beam 재개 fallback 검증)과 v2(`CoverageError::Regression` 즉시 기각 vs `Incomplete` 재색인 분리)에 3-way `(s0, parent, candidate)` 게이트 적용
- **`atlas-harness prepare` Prepared Workspace 자동화 (`crates/atlas-harness/src/{prepare,baseline,cdb_remap,main}.rs`)**:
  - 원본 저장소 보호 정책(`protected_paths`, `Original::check`, 자격증명 차단)을 유지한 채 외부 파일/디렉터리 심볼릭 링크·중간 링크 이탈·절대경로 링크·내부 비편집 링크·깨진 링크를 자동 분류(`--dry-run` 지원)
  - 정규 경로 기준 중복 제거 복사(Unix 실행 비트 `0o111` 보존, 쓰기 비트 제거), 중간 링크 없는 직접 상대 링크 재구성, 정적 CDB·`@rsp` `/prepared` 재매핑, 64자리 SHA-256 `prepared-manifest.json`(`originalPath`, `externalInputs`, `readonlyFiles` 포함 — `Baseline::Prepared` 순회 전 선로딩), `--config-out` TOML 생성 및 자체 `baseline::inspect` 검증 수행
- **전수 진단 JSONL 출력 & 빌드 보고서 경량화 (`crates/atlas-cpp/src/{parse,cache,worker,gather*,build,report}.rs`, `crates/atlas-cli/src/{args,run_build,cpp_build,update,output_guard}.rs`)**:
  - `repo-atlas build`/`update --diagnostics-out <PATH>` 추가: 인덱싱 전 선행 스테이징(`preflight_many`·`StagedSet::commit`), 병렬·캐시·샤드 빌드 모두에서 TU 순서대로 전수 진단 JSONL 스트리밍(미지원 모드는 종료 코드 2 거부)
  - `unitCoverage[].includes`에서 시스템·컴파일러 헤더를 제외(저장소·`include_roots`·비시스템 외부 프로젝트 헤더는 유지)하고 커버리지 포함 보고서를 compact JSON으로 기록해 대규모 보고서 용량을 대폭 절감
- **레거시 `0.5.3` 인덱스 마이그레이션 & 호환 (`crates/atlas-cli/src/{migrate,update,cdb,args,main}.rs`, `crates/atlas-harness/src/{workspace,cdb_remap}.rs`)**:
  - `repo-atlas migrate` 추가: `--report` 또는 `--compile-commands` + `--repo`(`--include-root`·`--path-map`·`--symlinks`·`--config` 지원)로 `compileConfig.units` 복원, `fileHashes` 기반 신선도·`reparseUnits` 판정, 해시 검증 후 `--snapshot-id` 설정(`--dry-run` 지원)
  - `atlas-harness run --atlas <0.5.3-atlas> --atlas-report <report>`가 재색인 없이 `compileConfig.units`를 검증·복원해 채택
- **RSI 후보 선정 편중 해소 & 에이전트 프로파일 전달 수정 (`crates/atlas-harness/src/{triage,workspace}.rs`, `crates/atlas-engine/src/hotspots.rs`)**:
  - `triage` `Mode::Perf` / `Objective::Runtime`에서 `[NestedLoop, LoopHotOp]` 라운드 로빈 인터리빙을 적용해 `nested_loop` 단독 독점을 해소하고, `C_HOT_OPS`를 멤버·자유/표준 C·C++ 3-카테고리로 확장(`push_back`, `std::ostringstream`, `stat`, `gzread` 등; `obj.stat()` 오탐 차단)
  - v2 `Round::agent()`가 `metrics-{round}.json`(또는 `--metrics`)을 `context::pack()`에 전달하도록 수정

## v0.5.9 (2026-12-23)

Wave 4 C/C++ RSI 프로파일 기반 최적화(8개 커밋, `FORMAT 26` 문자열 테이블 + 제로카피 대여 스트리밍 디코드 + `mono_ir`/`indirect`/`context`/`poly`/`records`/`triage` 전면 가속)를 통합한 성능·메모리 패치 릴리스. RocksDB 377 C++ TU(full / `--no-ir --no-code` / `--max-rss` / cold & warm)·libgit2 225 C TU·`validate`·`triage` 4종 합계 **12/12 출력 및 `report.unreached` 3/3의 100% 바이트 동등성**을 유지하며, 신규 외부 크레이트 없이 `#![forbid(unsafe_code)]`를 그대로 지킨다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` **유지**
- **파싱 캐시**: `repo-atlas-cpp-cache/26`으로 판 올림(`.r26` / `AC26`). TU별 문자열 테이블, `VariantMeta::has_placeholders` 플레이스홀더 검사 우회, LZ4 압축 `StoredIr` 지연 보관을 적용해 캐시 디스크 용량을 **-25.8% ~ -28.5%** 절감하고 웜 빌드 메모리와 CPU를 크게 낮춤(기존 `.r25` 캐시는 자동 무시되고 새로 채워짐)
- **묶은 형식(`packed`)**: 판 **4 유지**(`atlas-engine` 변경에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.9`**로 동기화

### 주요 변경 사항

- **`FORMAT 26` 문자열 테이블 + `Gather::add_raw` 제로카피 대여 스트리밍 (`crates/atlas-cpp/src/{cache,worker,gather,gather/stream,merge,parse,build}.rs`)**:
  - 로더 스레드는 디스크 읽기·LZ4 해제(`RawTu`)만 수행하고, 각 병렬 `Gather` 스레드가 문자열 테이블에서 `&str`을 제로카피 대여해 중복 헤더 `Def`·`RawRefSymbol`·`poly`·`indirect`·`tests_api` 항목을 힙 할당·cross-thread 해제 없이 즉시 필터링
  - `MergedDef`/`DefMeta` 분리(빈 필드 7종 제거 + 희소 메타데이터 박싱), 희소 `Firsts`, 해시 키 `by_key`/`ref_sym_by_key`, 정렬 `merge_facts`/지연 `kept_*`, CMake File API 시 `shown` 생략, 이진 트리 병렬 `merge_from`, 압축 `StoredIr`로 RocksDB 웜 빌드 **시간 -20.2% ~ -25.9% · Max RSS -25.6% ~ -28.2% (-277 ~ -359 MiB)** 절감
- **C++ 전용 `mono_ir` 경량 스캔 & 병렬 모듈 링크 (`crates/atlas-common/src/mono_ir/*.rs`, `crates/atlas-cpp/src/mono.rs`)**:
  - C++ 전용 ordinal `CppScan`/`contract_units_cpp`(불필요한 `sample_ir_chain`·문자열 맵 제거), 모듈별 `SymId -> Option<usize>` 선해석·병렬 링크, generation-stamped BFS, 64-샤드 `SymTable`, 병렬 `StoredIr::into_ir()` 스트리밍 해제로 `mono_ir` 구간을 대폭 단축
- **조립 해소·코드 절단·빌드 자체 검증 고속화 (`crates/atlas-cpp/src/{assembly,direct,indirect/*,poly/*,context/*,placement,records,targets,tests_api/*,cli/*}.rs`, `crates/atlas-cli/src/cpp_build.rs`, `crates/atlas-model/src/validate/*.rs`)**:
  - `context::apply` 상태 라벨 선포맷·O(E+R) 버킷 그룹핑·병렬 적용, `indirect/channels` `Fx`·중복 제거, `poly` `Fx`·소형 정렬 `Vec`·병렬 `ReceiverPlan`, 지연 `build_commands`
  - `Source::line_starts` 단일 패스 계산 재사용, `--no-ir --no-code` 시 불필요한 `outline` 생략, `path_name` 정확 용량 할당, 병렬 `function_records`/`ref_index`/`tests_api`, `build_cpp` 자체 검증의 중복 `body_hash` 재계산 생략(독립 `repo-atlas validate`는 전수 해시 검증 유지)으로 RocksDB `assemble` **-36% ~ -40%** 단축
- **`atlas-harness triage` 2.6× ~ 2.8× 가속 (`crates/atlas-harness/{Cargo.toml,src/{main,triage}.rs}`, `crates/atlas-engine/src/{view,hotspots,smells,graph/{build,reach}}.rs`, `crates/atlas-model/src/{schema,json/read}.rs`)**:
  - `atlas-harness`에 `mimalloc` 전역 할당자 적용, `File` 직접 스트리밍 `load_atlas` + `triage`의 미사용 `refs` 스킵, `View::command_counts_while` 64-wide 비트 병렬 BFS, `CtxGraph::build` 엣지 1회 순회 역전, `StaticMetricsIndex` 루프 플래그 + 병렬 `loop_hot_ops`로 `triage` 실행 시간 **-62.2% ~ -64.5% (2.64× ~ 2.82×)** 단축

## v0.5.8 (2026-12-23)

Wave 3 C/C++ RSI 프로파일 기반 최적화(7개 커밋)를 통합해 **대규모 C/C++ 색인(병합·`mono_ir`·조립)·`triage` 후보 분석의 실행 시간과 Peak RSS를 동시에 절감**한 성능 패치 릴리스. RocksDB 377 C++ TU(full / `--no-ir --no-code` / `--max-rss`)·libgit2 225 C TU·`validate`·`triage` 9종 출력 및 `report.unreached` 전 항목의 **100% 바이트 동등성**을 유지하며, 신규 외부 크레이트 없이 `#![forbid(unsafe_code)]`를 그대로 지킨다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` **유지**
- **파싱 캐시**: `repo-atlas-cpp-cache/25`(`.r25` / `AC25`) 와이어 형식 **유지**(`SortedVec` 투명 직렬화 및 `FxHashMap` 전환으로 기존 포맷과 완전 호환)
- **묶은 형식(`packed`)**: 판 **4 유지**(`atlas-engine` 변경에 맞춰 `viewer/dist/atlas.wasm` 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.8`**로 동기화

### 주요 변경 사항

- **공통 데이터 레이아웃 및 캐시·수집 최적화 (`crates/atlas-cpp/src/{sorted_vec,parse,cache,gather,merge,worker,poly/*}.rs`, `crates/atlas-model/src/fx.rs`)**:
  - `BTreeSet` 7개 필드를 `SortedVec<T>`(`#[serde(transparent)]`)로, `Call`/`ImplicitDtor`의 `Option<Receiver>`를 `Option<Box<Receiver>>`로 축소하고, `Merged::external_at`을 정렬 `Vec`(`OutsideAt`)으로 교체해 RocksDB 웜 색인 Peak RSS를 **-14.5% ~ -18.3%** 절감
  - `poly::Facts` 7개 맵을 `FxHashMap`으로 전환하고 `Tu::defs` exact-cap 역직렬화·`PathRestoreDeserializer` 원시 타입 우회·단어 단위 플레이스홀더 검사·클래스 중복 제거 및 병렬 `Gather`(`--max-rss` 시 단일 런)를 결합해 속도와 메모리를 동시 개선
- **`mono_ir` 스트리밍 소유권·역방향 도달 가지치기 (`crates/atlas-common/src/mono_ir/*.rs`, `crates/atlas-cpp/src/{mono,parse/driver}.rs`)**:
  - `mono_ir` 전체 맵을 `FxHash*`로 전환하고, 역방향 도달 가지치기(`useful`), 외부 노드 단위 `site_targets` 메모이제이션, `Scan::contract_units_owned` 조기 `UnitIr`/`Module` 해제로 RocksDB full `assemble` 시간을 **-25.1% ~ -33.9%** 단축
  - `clang++ -S -emit-llvm` 폴백 인자에서 불필요한 디버그 컬럼·TBAA·`llvm.ident`·커버리지 메타데이터를 제거
- **조립·코드 절단·파서 FFI 절감 (`crates/atlas-cpp/src/{assembly,records,direct,context,indirect*,parse/*,cli/scan,py_bridge,tcl_bridge/wrapper,refs,tests_api/scanner}.rs`)**:
  - `report.unreached`를 `History`/`View` 생성 없이 최종 엣지 직접 순회로 계산하고, `dep_hashes` 워커 버퍼 재사용·그래프 대상 함수 한정 `cut_code`·중첩 병렬 오버섭스크립션 해소를 적용
  - 호출 순회 중 Tcl/Py 브리지 힌트를 수집해 빈 워크를 생략하고, 단일 패스 CLI 스캔·지연 `refs` 위치 조회·중복 `libclang` FFI 호출을 제거
- **`triage` · 정적 메트릭 고속화 (`crates/atlas-engine/src/{hotspots,smells}.rs`, `crates/atlas-harness/src/triage.rs`)**:
  - 단일 패스 무복사 `function_metrics` + 병렬 `compute_static_metrics`, `SmellsResult::of_kinds` 선택 스캔 및 루프 키워드 사전 필터, 빈 프로파일 `hotspots()` 생략으로 `atlas-harness triage` 실행 시간을 **-30.2% ~ -45.0% (1.43× ~ 1.82×)** 단축

## v0.5.7 (2026-12-23)

대규모 C/C++ 제품(AlmaLinux 8 / glibc 2.28 / kernel 4.18 / perf 4.18 / Valgrind 3.16+ / `bwrap` / non-Git `prepared`)에서 `atlas-harness` v2 RSI를 첫 라운드부터 끝까지 실행할 때 가로막던 10개 실사용 장애와 운영 불편(Items 1–10)을 일괄 해소한 패치 릴리스. 외부 크레이트 추가 없이 `#![forbid(unsafe_code)]`와 `atlas-harness`의 `atlas-cpp` 비의존 경계를 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` 유지. 하네스 보고서/로그에 선택 필드 `indexSkipped`·`indexSource`(`baseline-summary.json`), `agentLog`(`log.jsonl`), `protectedRule`(`SandboxError`)가 추가됨(기존 소비자와 하위 호환)
- **파싱 캐시**: `repo-atlas-cpp-cache/25`로 판 올림(`.r25` / `AC25`). `Origin::Either` 재귀 트리를 평탄한 `Origin::Any(Vec<Origin>)`로 바꾸고 `CachedHead`에 `missing_include`·`failed` 메타데이터를 추가해 깊은 JSON 재귀 초과를 근본 제거하고 `--cache-errors`를 지원함(기존 `.r24` 캐시는 자동 무시되고 새로 채워짐)
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.5.7`에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.7`**로 동기화

### 주요 변경 사항

- **S0 `--atlas` 재색인 생략 및 `[cpp]` 색인 자원·훅 제어 (`atlas-harness/src/{config,workspace,gate,cdb_remap}.rs`, `atlas-cli/src/cdb.rs`)**:
  - `atlas-harness run --atlas <PATH>`로 전달된 기존 atlas가 S0의 `snapshot.id`, 파일 해시(`!symlinks` 포함), `compileConfig.units`(`repo-atlas cdb units` 대조)와 일치하면 S0 재색인을 생략(`durationsMs.index = 0`, `indexSkipped = true`, `indexSource = "supplied"`)
  - v2 TOML `[cpp]`에 `jobs`, `cache_dir`, `fast_pch`, `pch_warm`, `index_cmd`(`Stage::Index`), `allow_full_reindex`(기본 `true`, `false` 시 라운드 중 전체 재분석 대신 후보 기각)를 노출
- **단계별 샌드박스 정책, `{stage}` 전달 및 구조화 진단 (`atlas-harness/src/{sandbox,config,workspace,agent,test_runner}.rs`)**:
  - `sandbox_cmd`에 `{stage}` 치환 변수와 `ATLAS_SANDBOX_STAGE` 환경 변수(`agent`/`generate`/`cdb`/`build`/`test`/`measure`/`profile`/`index`)를 전달
  - `bwrap` 모드에 `[execution.stage.<name>]` (`network = true|false`, `$HOME` 엄격 하위 경로 `ro_paths`)를 추가해 에이전트 프리셋(`--agent claude`/`codex`)·분산 빌드·라이선스 서버 접근을 단계별로 허용하면서 P4 자격증명(`P4TICKETS`/`.p4*`)·바이너리·원본 저장소·`private/`는 계속 차단
  - `ro_paths`·자동 마운트 거부 시 `SandboxError`에 구체적 `evidence.path`, `protectedRule`, `reason`, 조치 방법을 기록하고 `run_v2` 표준오류로 출력
- **`perf script`·DHAT v1 지원, 빈 프로파일 차단 및 `--root` 프로파일 스코핑 (`atlas-cli/src/ingest.rs`, `atlas-harness/src/{gate,ratchet}.rs`)**:
  - `repo-atlas ingest-profile --format perf`(및 `--format perf-script`)가 RHEL 8 / `perf 4.18` 기본 `perf script` 출력을 직접 파싱하며, raw/gzip `perf.data` 바이너리는 명확한 안내와 함께 거부
  - Valgrind 3.16 이하 DHAT v1(`dhatFileVersion: 1`, `aps` 필드)을 지원하고, 입력별 레코드가 0건이면 종료 코드 2로 실패. 하네스도 빈 프로파일 시 `no_candidates` 대신 프로파일 오류로 즉시 중단
  - `ingest-profile --root <함수/커맨드 ID>` 및 TOML `[profile] root`로 지정 핸들러 하위 스택만 집계
- **커맨드 기준 CDB 슬라이스 & `run` 후보 시드 스코핑 (`atlas-cli/src/cdb.rs`, `atlas-harness/src/{triage,workspace,beam,ratchet,main}.rs`)**:
  - `repo-atlas cdb slice <ATLAS> --command <ID> [--depth N] --cdb <FULL> --out <SUB> [--include-files <LIST>]` 및 `repo-atlas cdb units` 추가
  - `atlas-harness run` CLI(`--seed`, `--seed-direction`, `--seed-depth`, `--include-prefix`)와 TOML(`[rsi]` / v1 `[target]`)에서 커맨드·함수 하위 트리로 후보 선정을 제한(시드 설정은 `agent_config_sha256`에 포함돼 `--baseline-only` → `--resume --seed` 전환 지원)
- **대형 C/C++ 색인 안정성 강화 (`atlas-common/src/lib.rs`, `crates/atlas-cpp/src/{build,cache,worker,report,poly/*}.rs`, `crates/atlas-cli/src/args.rs`)**:
  - `Origin::Any(Vec<Origin>)` 평탄화로 JSON 깊이 `recursion limit exceeded` 근본 제거
  - 워커 `READY_MAGIC` 핸드셰이크 및 단일 TU 크래시 격리·자동 재기동(`jobs=1`/lazy 경로 포함), 오류 TU 캐시 보존(`--cache-errors`), Linux 메모리 상한 기반 우아한 워커 리사이클 및 로더 백프레셔(`--max-rss <SIZE>`) 추가
- **에이전트 출력 보존 · `--control-bin` npm 래퍼 자동 해석 · 문서화 (`atlas-harness/src/{agent,workspace,gate}.rs`, `README.md`, `docs/*`)**:
  - 기각·실패·시간초과 시도를 포함해 매 시도의 에이전트 `stdout`/`stderr`와 프롬프트를 호스트 전용 `<run_dir>/reports/<slot>/attempt-<n>/{agent.log,prompt.md}`에 보존
  - `--control-bin`에 npm Node 래퍼(`bin/repo-atlas.js`·Windows `.cmd`/`.ps1` shim)가 전달되면 실제 네이티브 바이너리와 번들 `libclang` 경로(`private/control-bin/libclang.path`)를 자동 해석하며, `initialize()` 실패 시 읽기 전용 `state` 디렉터리를 자동 해제(`unseal_tree`)
  - `[[cpp.command_registrars]]`(0-based `name_arg`/`handler_arg`, 매크로/캐스트/변수 인자 동작) 및 v0.5.7 전체 옵션을 `README.md`, `SKILL.md`, `BUILD-GUIDE.md`, `P4-RSI-GUIDE.md`, `DATA-SCHEMA.md`에 문서화

## v0.5.6 (2026-12-23)

프로파일 기반 병렬 웨이브 C/C++ RSI(Wave 1·2 누적 9개 최적화 커밋)를 통합해 **대규모 C/C++ 웜 캐시 병합·`validate` 스트리밍 검증·콜드 파싱·리포트 출력**의 Peak RSS, CPU 명령 수 및 실행 시간을 크게 절감한 성능 패치 릴리스. 모든 JSON·리포트 의미 출력과 5개 C/C++ 벤치마크 워크로드의 바이트 동등성을 유지하며, 외부 크레이트 추가 없이 `#![forbid(unsafe_code)]`를 그대로 지킨다. `atlas-data`(`repo-atlas/1`)·`delta`·`packed` v4·파싱 캐시 `FORMAT 24`·`libatlas_clang` 사이드카(`clang-v0.3.0`, ABI v3) 및 기존 Git(`version = 1`)/Perforce(`version = 2`) 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` 유지
- **파싱 캐시**: `repo-atlas-cpp-cache/24` **유지**
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.5.6` 및 `atlas-model` 최적화에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.6`**로 동기화

### 주요 변경 사항

- **`atlas-cpp` 헤더 사실·수신자 플로우 중복 제거 및 단계별 조기 해제 (`crates/atlas-cpp/src/{gather,merge,assembly,direct,placement,records,poly/facts}.rs`)**:
  - TU 수집 단계에서 그룹별 중복 헤더 사실(`tests_api.decls`, `indirect.flows`/`Val`, `poly.methods`, `poly.flows`, `poly.bindings`)과 미사용 owner를 조기 정리해 대규모 C++ 웜 병합 Peak RSS를 44% 이상 절감
  - `assembly` 단계별 입력 조기 drop, 함수당 단일 정렬 엣지 인덱스, 단일 버퍼 `dep_hashes`, in-place `cut_code` 적용
- **`atlas-cpp` 간접/다형/컨텍스트 해석 및 파싱·캐시 경로 최적화 (`crates/atlas-cpp/src/{cache,worker,parse*,refs,indirect/*,poly/*,context/*}.rs`)**:
  - `indirect`·`poly`·`context` 키/값 차용, 슬롯 셋 move, flat context 배열 및 `FxHash` 적용
  - 파싱 캐시(`FORMAT 24` 유지) `&str` 의존성 경로 차용, 세션 소유 버퍼 재사용, 1바이트 placeholder fast-path 및 직접 오프셋 웜 로드 적용
  - TU 단위 AST walk 버퍼 재사용, leaf child libclang 조회 생략, 클래스별 템플릿 인자 캐시 적용
- **`atlas-model`·`atlas-cli` 스트리밍 검증/리포트 및 `--no-code` 조기 해제 (`crates/atlas-model/src/{validate/file,schema,json/*}.rs`, `crates/atlas-cli/src/{format,cpp_build,update}.rs`, `crates/atlas-cpp/src/report.rs`)**:
  - `repo-atlas validate` 및 `read_checked`가 `serde_json::Value` DOM과 전체 원문 메모리 적재 없이 스트리밍 타입 검증 수행(비표준/오류 JSON 안전 폴백 유지)
  - `write_cpp_report`를 `serde_json::to_writer_pretty` 스트리밍으로 전환하고, `UnitCoverage::new` 스레드별 include 경로 정규화 공유 및 `--no-code` 본문 조기 해제 적용
  - 레코드 목록 초기 용량 튜닝 및 인라인 JSON 쓰기로 읽기 할당·복사 절감
- **실측 A/B 개선 결과 (Linux x86-64, `v0.5.5` 대비 `hyperfine 2.0` 교차 6쌍 중앙값, 전 워크로드 `BYTE=` 일치)**:
  - `cpp-rocksdb-warm` (377 C++ TU, 100% 캐시 병합): Peak RSS **-44.4%** (`1288.9 → 716.9 MiB`, -572 MiB), CPU instructions **-25.6% (1.34×)**, Wall-clock **-2.3%**
  - `cpp-rocksdb-validate` (50 MB C++ JSON): Wall-clock **-71.7% (3.54×)**, CPU instructions **-60.7% (2.54×)**, Peak RSS **-76.3%** (`486.7 → 115.6 MiB`)
  - `cpp-rocksdb-cold8` (8 heavy `db/*.cc` TU, `--no-cache -j4`): Wall-clock **-20.5% (1.26×)**, CPU instructions **-1.5%**
  - `holdout-libgit2-warm` (225 C TU): Wall-clock **-14.3% (1.17×)**, CPU instructions **-28.1% (1.39×)**, Peak RSS **-11.5%**
  - `holdout-libgit2-cold` (225 C TU, `--no-cache -j8`): Wall-clock **-3.9%**, CPU instructions **-2.8%**

## v0.5.5 (2026-12-23)

`atlas-harness` Self-RSI(4라운드 누적 9개 최적화 커밋)를 통합해 **`build`(SCIP/추출)·`diff-data`·`pack`(오프라인 HTML 압축)**의 CPU 명령 수, 실측 실행 시간 및 Peak RSS를 대규모로 절감한 성능 패치 릴리스. 모든 JSON·`diff-data` 출력 바이트와 `pack` 압축 페이로드의 비트 동등성을 유지하며, 외부 크레이트 추가 없이 `#![forbid(unsafe_code)]`를 그대로 지킨다. `atlas-data`(`repo-atlas/1`)·`delta`·`packed` v4·파싱 캐시 `FORMAT 24`·`libatlas_clang` 사이드카(`clang-v0.3.0`, ABI v3) 및 기존 Git(`version = 1`)/Perforce(`version = 2`) 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` 유지
- **파싱 캐시**: `repo-atlas-cpp-cache/24` **유지**
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.5.5` 및 모델·엔진 성능 개선에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.5`**로 동기화

### 주요 변경 사항

- **`atlas-pack` 병렬 청크 압축·제자리 버퍼 재사용·자체 `deflate` 구현 (`crates/atlas-pack/src/{lib,gzip,deflate}.rs`, `crates/atlas-cli/src/format.rs`)**:
  - `atlas-data` 입력 JSON 버퍼를 검증 후 해제하지 않고 메타데이터·코드 청크 압축기·워커 스크래치 공간의 단일 아레나로 재사용하며, HTML 페이지를 `StagedSet` 임시 파일로 직접 스트리밍(`built.page.write_to`)해 `A03` 원자적 게시를 유지하면서 Peak RSS를 대폭 절감
  - `zlib-rs 0.6.8` 기반 순수 안전한 Rust(`#![forbid(unsafe_code)]`) `deflate.rs`와 병렬 코드 청크 압축기를 도입하고 `atlas-pack/build.rs`·`desktop/build.rs`에 `rerun-if-changed`를 보강
- **`atlas-model` 경량 스트리밍 JSON 리더/라이터 & `CallGraph::read` (`crates/atlas-model/src/{callgraph,json,packed,schema,history}.rs`)**:
  - `Atlas`/`CallGraph` 경로에 스트리밍 JSON 파서·직렬화기(`json/read.rs`, `json/write.rs`)와 코드 본문을 건너뛰는 경량 `CallGraph::read`를 도입하고, 비표준 입력 시 `serde_json`으로 안전 폴백하며 `packed::structure_into`의 중간 할당을 제거
- **`atlas-engine` `graph_diff` 경량화 (`crates/atlas-engine/src/graph_diff.rs`, `crates/atlas-cli/src/diff_data.rs`)**:
  - `diff-data`가 전체 `Atlas` 대신 경량 `CallGraph`를 직접 읽고, 엣지 목록 조립·JSON 직렬화 경로의 임시 할당과 문자열 복사를 제거
- **`atlas-extract` 구문 범위(`spans.rs`) 및 lowering 최적화 (`crates/atlas-extract/src/{syntax/spans.rs,process/lower.rs,symbol.rs}`)**:
  - SCIP 심볼·구문 범위 조회와 `lower.rs` 처리 경로의 반복 탐색·할당을 줄여 Rust SCIP 인덱싱 명령 수와 실행 시간을 단축
- **실측 A/B 개선 결과 (Linux x86-64, `v0.5.4` 대비 `hyperfine 2.0` 8쌍 중앙값)**:
  - `engine-diff-data`: 실측 Wall-clock **-68.1% (3.13×)**, CPU instructions **-58.9% (2.43×)**, Peak RSS **-66.6%** (`95.5 → 31.9 MiB`)
  - `pack-html` / `holdout-v041-pack`: 실측 Wall-clock **-20.3% / -19.8% (1.25×)**, CPU instructions **-53.2% / -53.9% (2.14–2.17×)**, Peak RSS **-45.4% / -43.1%**
  - `rust-scip-build` / `holdout-v041-build`: 실측 Wall-clock **-18.7% / -14.7% (1.17–1.23×)**, CPU instructions **-42.3% / -40.8% (1.69–1.73×)**, Peak RSS **-2.6% / -0.3%**

## v0.5.4 (2026-12-22)

대규모 Perforce C/C++ 실사용에서 확인된 설치 직후 `EACCES`, `bwrap` 외부 P4 심볼릭 링크 차단 오류, `--report` 방향 혼동·기존 결과 덮어쓰기, 축소 CDB 기반 가짜 삭제 delta를 근본 해결하고, 실행 노드 사전 점검(`plan --check-execution`), 외부 링크 전수 JSONL 내보내기(`plan --external-links-out`), 전역 문맥 보존 스코프 `triage`, 기준본 단독 검증(`run --baseline-only`→`--resume`) 및 `gate` 버전·브리지 보고서 동기화를 추가한 패치 릴리스(`A01–A04`, `B01`, `B03-1`, `E01`, `E04-1`, `F01`). `atlas-data`(`repo-atlas/1`)·`delta`·`packed` v4·파싱 캐시 `FORMAT 24`·`libatlas_clang` 사이드카(`clang-v0.3.0`, ABI v3) 및 기존 Git(`version = 1`) 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` `compileConfig`에 선택 필드 `units`(정렬된 TU 목록, 다중성 유지)를 추가하고, `build --report`에 `toolVersion`·`cppCommands`를 추가함(비어 있으면 생략되어 기존 소비자와 호환). `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` 유지
- **파싱 캐시**: `repo-atlas-cpp-cache/24` **유지**
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.5.4` 및 `atlas-engine` 변경에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **CLI 덮어쓰기 정책**: `repo-atlas build`/`update`/`pack`은 기존 출력 파일이 있으면 기본적으로 쓰기 전에 종료 코드 2로 거부하며, 교체가 의도된 경우 `--overwrite`를 지정해야 한다. `repo-atlas update`는 C/C++ 기준본에 대해 전체 CDB를 요구하며, `0.5.3` 이하 레거시 기준 atlas는 `--base-report <PATH>`로 전체 빌드 보고서를 함께 지정하거나 `0.5.4+`로 재빌드해야 한다
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.4`**로 동기화

### 주요 변경 사항

- **Linux npm `0755` 실행 비트 보장 및 `run.js` `EACCES` 진단 (`A01`, `scripts/stage-npm.mjs`, `npm/repo-atlas/bin/run.js`, `.github/workflows/release.yml`)**:
  - `stage-npm.mjs --pack`에 표준 준수 TAR 모드 파서·정규화기(`ustar` prefix, PAX `x`/`g`, GNU `L`, 체크섬·잘린 블록·미지원 typeflag 검증)를 추가해 Unix 바이너리·메타 CLI 엔트리의 `0755` 모드(`run.js`는 `0644` 유지)를 검증 후 `tarballs.json`을 생성하고, `release.yml`에서 검증된 `.tgz` 직접 게시와 임시 prefix 절대경로 신규·업그레이드 스모크를 실행
  - `npm/repo-atlas/bin/run.js`가 `EACCES` 발생 시 OS별로 실행 비트 누락과 `noexec`/소유권/LSM/ACL 원인을 구분해 안내(자동 `chmod`/`sudo` 미수행)
- **`bwrap` 외부·중간 링크·단일 파일·usrmerge P4 안전 마스킹 (`A02`, `crates/atlas-harness/src/sandbox.rs`)**:
  - `bwrap` 마운트 순서(`--tmpfs /tmp`/`/home`, `/dev`/`/proc`, `SYSTEM`+`ro_paths`, `inv.mounts`)를 반영한 `MountTable`과 `join_nonempty`·가상 상위 디렉터리·단계별 링크 해석을 도입해 외부 다단계 심볼릭 링크·중간 디렉터리 링크·단일 파일 복수 Bind·usrmerge(`/usr`+`/bin`)·`--tmpfs /tmp` 하위 마운트의 모든 노출 `p4`를 전 Stage에서 마스킹하고 구조화 `SandboxError`로 보고
- **`--report` 방향 표기, 전체 입력 보호 및 스테이징 게시 (`A03`, `crates/atlas-cli/src/output_guard.rs`, `crates/atlas-harness/src/{gate,workspace}.rs`)**:
  - `build`/`update`의 `--report`(`--report-out`, `WRITE:`)와 `gate`/`mcp`의 `--report`(`--report-in`, `READ:`) 방향을 명시하고 `--overwrite`를 추가
  - 파싱·색인 전에 명시 입력과 자동 탐색·종속 입력(`compile_commands.json`, `atlas.toml`, `pack` 템플릿/`dist`, `statechart` 파일) 충돌 및 `--out`=`--report` 충돌(Unix `(dev, ino)` / Windows 대소문자 무시 정규화·최심 조상 정규화)을 종료 코드 2로 차단하고, `StagedSet`(`create_new` 임시 파일 + 검증 후 단일 `rename`)으로 게시. `atlas-harness`의 `snapshot`/`updated`/`index`도 `.pending.<pid>.<seq>` 임시 경로 게시로 전환
- **전체 CDB TU 다중성 검증, 레거시 `--base-report` 및 제어 바이너리 4-조합 호환 (`A04`, `atlas-model`, `atlas-cpp`, `atlas-cli/src/update.rs`, `atlas-harness`)**:
  - `CompileConfig.units`에 정렬된 TU 다중성을 기록하고 `update`에서 디스크에 살아 있는 TU 누락, 복수 컴파일 구성 축소(`-DA/-DB`→`-DA`), 미등록 `@` 외부 루트, `status == "failed"` 파싱 실패를 차단(실제 삭제는 `overlay`+루트+외부 루트 `NotFound` 확인 시 허용)
  - `0.5.3` 이하 레거시 atlas용 `--base-report` 엄격 검증(부분 `--shard`/`--pch-warm` 보고서 차단)과 `atlas-harness` 전 진입점의 실제 제어 바이너리 `update --help` 프로브·4-조합 호환성 검사·승격 시 `units` 동기화를 추가
- **실행 노드 준비 점검 · 외부 링크 전수 JSONL · 스코프 `triage` · `--baseline-only` · `gate` 보고서 동기화 (`B01`, `B03-1`, `E01`, `E04-1`, `F01`)**:
  - `atlas-harness plan --check-execution`: 3단계 분리 평가로 매핑·링크 실패 뒤에도 `sandbox`/`cdb`(`cdb_cmd` 우선·빈 명령 `cdb_cmd_empty`·정적 CDB 메모리 드라이런)/`build`/`test`/`workload` 준비 상태와 9개 Stage `budgetScope`를 무실행·무쓰기로 보고(`--redact` 지원)
  - `atlas-harness plan --external-links-out <PATH>`: 50건 상세 상한을 넘는 전체 외부 링크 위반을 `targetGroup` 포함 JSONL로 원자적 내보내기(`--redact` 일관 적용, `prepared_manifest`·원본·입력 충돌 차단, `UnopenedChanges`/`Inspection` 후속 실패 시에도 완료된 검사 결과 게시)
  - `atlas-harness triage` + `atlas-engine`: `--include-prefix`, `--files-from` (`-` stdin), `--seed`/`--depth`/`--direction`, `--time-budget` 추가. 전체 `View` 순위 동등성을 보존하며 선형 비구체화 문맥 전이·`entry_ctx` 사전 인덱싱·최적 방향(`min(K, |R|)`) 개수 전용 집계로 대규모 그래프 성능을 개선
  - `atlas-harness run <REPO> --baseline-only`: 에이전트 없이 S0 수집·CDB·인덱싱·빌드·테스트·측정 후 `private/baseline-summary.json`과 `report.json` `baselineSummary`를 기록하고 종료. 분할 `RunFingerprint`(`s0_config_sha256` / `agent_config_sha256`)로 중단 안전하게 `--resume --agent-cmd` 1라운드로 전환
  - `gate --format json`: `--snapshot-id` 없는 atlas에서 `report["toolVersion"]` 폴백과 `gateToolVersion`을 출력(기존 `--prev` 비교 유지)하고, `cpp_snapshot()` 말미에 Tcl/Py/TS 브리지 병합 후 `report.functions`/`report.commands`(`cppCommands` 보존)를 동기화

## v0.5.3 (2026-12-22)

Helix Core 2025.2 `-ztag -Mj`에서 `OutputInfo`(`level`+`data`) 레코드가 파일 레코드로 오인되어 부분 매핑 루트의 `plan --full`이 `missing P4 local path` / `config_invalid`로 중단되던 결함을 수정하고, 명령별 로컬 경로 해석·실패 단계·확정 매핑 보존과 `--redact` 강화를 담은 패치 릴리스(`R1–R7` + 실제 `p4d 2025.2` 회귀 검증). `atlas-data`(`repo-atlas/1`)·`delta`·`packed` v4·파싱 캐시 `FORMAT 24`·`libatlas_clang` 사이드카(`clang-v0.3.0`, ABI v3) 및 기존 Git(`version = 1`) 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` 및 `baseline.json` 스냅샷 지문 계산 유지. `atlas-harness plan --format json` 실패 진단에 `p4_local_path_unresolved`와 `baseline_inspection_failed` 코드 및 `details` 메타데이터(`stage`, `command`, `queryScope`, `scopeCount`, `recordIndex`, `recordKind`, `presentFields`, `mappingResolved`)를 추가
- **파싱 캐시**: `repo-atlas-cpp-cache/24` **유지**
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.5.3` 버전 bump에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.3`**으로 동기화

### 주요 변경 사항

- **Helix Core 2025.2 `-ztag -Mj` `OutputInfo` 분류 & `WhereFiles` 활성 매핑 귀속 (`p4.rs`)**:
  - `reconcile -n` 등에서 정상 파일 레코드와 섞여 나오는 `OutputInfo`(`{"data": "...", "level": N}` 및 `code: "info"` — 예: `#have < #head` `must sync/resolve`, `also opened by`, 0바이트 `empty, assuming text.`, `unreadable, assuming text.`)를 파일 레코드와 분리해 `missing P4 local path` 오탐을 제거
  - `code`/`generic`/`severity`/`has_file_keys`를 공통 기준으로 분류해 `level`+`generic=6/36/38`, 낮은 `severity`의 `not in client view`, `severity=1` 파일 레코드, 비정상 `code`를 누락 없이 보존하며, `WhereFiles` 혼합 배치에서는 서버 순서 `apply_where_rows`를 먼저 적용해 `UnsupportedView` 우선순위와 정확한 누락 depot 귀속을 보장
  - `P4Client::connect()`의 `info`/`client`/`active_root` 실패를 타입화된 `P4Error`로 반환
- **명령별 2-pass 경로 해석, 행 단위 검증 & 확정 매핑 보존 (`baseline.rs`, `workspace.rs`)**:
  - `have`·`opened`·`reconcile -n`의 로컬 절대 `path`/로컬 `clientFile`/`//client/...`·`by_depot`·`depotFile` 단독 레코드(배치 `WhereFiles` + `resolve_where_by_depot` 유일성 검증)를 교차 검증하고, Windows UNC `active_root`·`//client/` 중첩 모호성, 대소문자 동치 키(`by_local_key`), `Opened.action` 및 `reconcile add`/`have` 충돌을 fail-closed로 차단
  - `files`·`fstat`(선택 `clientFile` 대조 포함)·`verify_where`를 원본 응답 순서에서 검증하고 실패 시 `p4_local_path_unresolved` 또는 `p4_indeterminate`에 `stage`·`command`·`queryScope`(분할 `reconcile` 범위 포함)·`recordIndex`·`recordKind`·`presentFields`·`mappingResolved`와 확정 `mapping`을 보존
  - `config_invalid`를 실제 설정 파일·TOML·버전·스키마 검증 경계로 한정하고, 매핑 전/후 경로 I/O 및 검사 실패는 `baseline_inspection_failed` 또는 해당 `p4_*` 코드와 `stage`로 분리
- **`--redact` 강화 · 문서 · 회귀 테스트 (`workspace.rs`, `docs/P4-RSI-GUIDE.md`, `tests/e2e/p4_rsi.rs`)**:
  - `plan --redact`에서 `stage`·`command`·`recordKind`와 표준 P4 태그(`presentFields` allowlist)·표준 `fileType` 문법만 원문 유지하고 비표준 키(`field1`)·비표준 타입(`type1`)·`queryScope`·`stderr`를 일관 치환
  - `docs/P4-RSI-GUIDE.md` 실패 코드 표 갱신, `R1–R7` E2E 인수 테스트 추가, `optional_real_p4d_smoke`에 실제 Helix Core 2025.2 부분 매핑·`level: 1`/`level: 34`·`--redact` 회귀 검증 추가

## v0.5.2 (2026-12-22)

공통 부모 아래 복수 하위 모듈·개별 파일·`-` 제외·재매핑이 혼재하는 **Perforce 부분 매핑 View 지원(`S1–S7`)**, Helix Core 2025.2 `-ztag -Mj` 정밀 오류·권한 분류, 외부 링크 체인 일괄 진단, 외부 공유용 관계 보존 치환(`atlas-harness plan --redact`), 외부 배치 빌드 격리 가이드 및 2라운드 채택·기각/`prepared` 선별 복사 예제를 담은 패치 릴리스. `atlas-data`(`repo-atlas/1`)·`delta`·`packed` v4·파싱 캐시 `FORMAT 24`·`libatlas_clang` 사이드카(`clang-v0.3.0`, ABI v3) 및 기존 Git(`version = 1`) 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` 유지. `atlas-harness`의 `baseline.json`(`Manifest`)에 선택 필드 `mapping`, `readonlyFiles`, `uncheckedRestoredSymlinks`를 추가하고, 표시용 `mapping`/`uncheckedRestoredSymlinks`는 `s0_snapshot_id` 계산에서 제외해 기존 `v0.5.1` 스냅샷·`--resume` 지문과 호환됨
- **파싱 캐시**: `repo-atlas-cpp-cache/24` **유지**
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.5.2` 버전 bump에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.2`**으로 동기화

### 주요 변경 사항

- **Perforce 부분 매핑 View 3상태 판정 & 정밀 범위 수집 (`p4.rs`, `baseline.rs`, `S1–S7`)**:
  - Helix Core 2025.2 `-ztag -Mj` JSON 출력에서 `code` 키 유무와 무관하게 `severity`/`generic`/`data`를 분류하고, `ExPROTECT`(`severity=2, generic=17`) 권한 거부를 빈 응답보다 최우선 차단하며 `EV_CONFIG=36`/`EV_COMM=38` 연결·설정 오류를 정확히 구분
  - `P4ReadCmd::WhereScope`와 `WhereFiles`를 분리하고 `client -o` 원본 View(인용부호 포함)와 교차 검증해 `&` ditto·`*`/`%%` 부분 와일드카드·모호한 `+` overlay를 명시 거부(`UnsupportedView`)하며, `<parent>/...` 자체 미매핑 상태에서도 복수 하위 매핑·개별 파일·`-` 제외·재매핑을 순서 보존 `ScopeMapping`으로 해석
  - `Have`·`Opened` 및 깊은 제외 트리를 재귀 분할하는 `collect_reconcile_scopes`를 최초·사후 재검증에 일관 적용해 미매핑 로컬 폴더·제외 디렉터리 탐색을 방지하고, `have` 0건 시 `mapping.status = "mapped"`를 보존한 채 `p4_no_have_files`로 진단
  - `Manifest.readonly_files` 정확 파일 보호와 컴포넌트 경계 `matches_path_prefix`를 도입해 `core/math.c` 복원·금지가 `core/math.cpp`나 `modA`가 `modA2`를 오차단하지 않도록 수정하고, Windows 8.3 단축 경로 `active_root` 정규화를 보강
- **외부 링크 체인 일괄 진단 · `plan --redact` · 구조화 오류 경계 (`baseline.rs`, `workspace.rs`, `config.rs`, `main.rs`)**:
  - 외부 링크 차단 정책을 유지하면서 `LinkCollector`·POSIX 커널 순서 `trace_symlink`으로 논리 경로·중간 링크 체인·최종 대상·거부 사유(`intermediate_symlink_escapes_workspace`, `symlink_loop`, `hop_limit_exceeded`, `permission_denied`, `broken_target` 등)와 상세 상한(50건)/생략 건수/`scanTruncated` fail-closed를 일괄 진단
  - `atlas-harness plan` 전 실패 경로를 단일 출력·오류 경계로 통합해 `--format json`에서 `code`/`field`/`reason`/`fix`/`details`와 확정 `mapping` 상태를 출력 후 비0 종료하며, 외부 공유용 `plan --redact` 옵션으로 서버·사용자·client·절대경로·중첩 `state_root`/`output_dir`·depot·파일명·동적 workload 이름을 stdout/stderr 모두에서 관계 보존 치환
- **도움말 · 문서 · 실행 예제 · npm 번들 (`docs/P4-RSI-GUIDE.md`, `examples/`, `scripts/stage-npm.mjs`)**:
  - `atlas-harness run --help`에 `version = 1` Git 모드와 `version = 2` Perforce/`prepared` 모드를 병기하고, `@bitefoundry/repo-atlas` npm 패키지에 `docs/P4-RSI-GUIDE.md`를 동봉
  - `docs/P4-RSI-GUIDE.md`에 `external_inputs`·`ro_paths`·`allowed_external_prefixes` 정확 비교표, 외부 배치 빌드 실행기·격리 경계(`P4*` 차단 유지·`custom` 래퍼 계약), 부분 매핑·`--redact` 사용법을 추가
  - 2라운드 기각+채택·누적 패치 재적용 예제(`examples/p4-cpp-rsi/`)와 client 외부 공유 트리 선별 복사·링크/CDB 재매핑·외부 manifest 예제(`examples/p4-cpp-rsi-prepared-links/`)를 추가

## v0.5.1 (2026-12-22)

Git 저장소나 P4 서버 쓰기 없이 Perforce(`have`) 또는 독립 준비(`prepared`) 기준본에서 비-CMake C/C++ 저장소의 반복 성능·구조 개선 루프를 실행하고 검증된 누적 패치와 보고서를 내보내는 **무-Git Perforce C/C++ RSI (`version = 2`)** 지원 릴리스. 기존 Git(`version = 1`) 동작과 `atlas-data`(`repo-atlas/1`)·`delta`·`packed` v4·C/C++ 파싱 캐시 `FORMAT 24`·번들 `libatlas_clang` 사이드카(`clang-v0.3.0`, ABI v3) 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-metrics/1`, `repo-atlas-coverage/1` 유지. `build --report` / `update --report`에 선택 필드 `unitCoverage`, `skippedUnitFiles`를 추가함(비어 있으면 생략되어 기존 소비자 그대로 호환)
- **파싱 캐시**: `repo-atlas-cpp-cache/24` **유지**
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.5.1` 버전 bump에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.1`**으로 동기화

### 주요 변경 사항

- **읽기 전용 Perforce 어댑터 & 실행 계획 (`atlas-harness plan`, `p4.rs`, `baseline.rs`)**:
  - 10개 읽기 명령만 허용하는 `P4ReadCmd` 화이트리스트(`info`, `client -o`, `where`, `have`, `files`, `fstat`, `opened`, `changes -s shelved`, `reconcile -n`, `-ztag -G -x - print`)를 구현해 원본 client·P4 서버 쓰기를 타입 수준에서 차단
  - `atlas-harness plan <path> --config <v2.toml> [--vcs auto|p4] [--format text|json] [--full]` 추가: 디스크·서버 쓰기 0건으로 `activeRoot`, `view`, `analysisRoot`, `buildRoot`, `editable`/`readonly`/`externalInputs`, `writeScope`, 미오픈 변경 상태(`unknown` / `--full` `checked`) 및 누락 설정 진단을 stdout 출력
  - 파일별 `#have` 리비전(`have`)과 독립 사본(`prepared` + 선택 SHA-256 manifest) 기준본을 지원(`submitted`는 명시 오류); `opened` 파일 자동 제외·순수 `#have` 무손실 복원(비UTF-8 포함)·수집 사후 `reconcile -n` 재검증으로 혼합 스냅샷 차단
- **파일시스템 격리 작업공간, CDB 재매핑 & 비-CMake 빌드/테스트/측정 (`workspace.rs`, `sandbox.rs`, `cdb_remap.rs`, `test_runner.rs`, `measure.rs`)**:
  - `private/`(하네스 전용)와 `work/slot-*`(후보 격리)를 분리하고, Linux 최소 루트 `bwrap --unshare-net --unshare-pid` + `P4*`/바이너리 마스킹 및 사용자 격리 실행기(`sandbox = "custom"`), 프로세스 그룹 타임아웃·슬롯 taint를 구현
  - 공유 `atlas-common::cdb_path` 기반으로 CDB, 중첩 `@rsp`, MSVC `/I`/`/FI`, `gen_cmd` 생성 헤더의 원본 경로 누출을 빌드 전에 차단하고, 후보 `CandidateIdentity`를 인덱스·MCP·빌드·보고서에 일관 연결
  - 비-CMake `{ argv, cwd }` 빌드·테스트·측정·비교기 래퍼, 이름별 테스트 비교(`json`/`junit`/`ctest`; `Fail -> Timeout`/`SEGFAULT` 무조건 기각), `before_bin`/`after_bin` 읽기전용 A/B 측정·지표 잠금, 불변 `run_fingerprint.json` vs 가변 `current.json` `--resume` 복구 및 Beam 토너먼트/스태킹 구현
- **원자적 패치 Export & 문서·예제 (`export.rs`, `patch.rs`, `docs/P4-RSI-GUIDE.md`, `examples/p4-cpp-rsi/`)**:
  - `unsafe`-free `.bundles/<seq>` + 원자적 `current` 포인터 교체로 원본 client 외부에 `baseline.json`, 자가 검증된 `accepted.patch`, P0-6 메타데이터 `changes.json`, `report.md`, `report.json`을 출력하고 기존 사용자 파일을 보존
  - `repo-atlas build`/`update`에 `--no-git`, `--no-cmake`, `--report`, `--changed-files-json`과 전 경로 TU 의존성 coverage 보고를 추가(`atlas-cpp`, `atlas-cli`)
  - 인수 테스트 `A01–A12`(실제 `repo-atlas`, `git`/`cmake` 0회 카나리아, 실 Linux `bwrap`, `patch -p1 --dry-run`), 비-CMake C++ 예제(`examples/p4-cpp-rsi/`), 운영 가이드(`docs/P4-RSI-GUIDE.md`) 추가

## v0.5.0 (2026-12-22)

Rust와 C/C++ 저장소의 런타임·메모리 성능을 자율적으로 반복 개선하는 폐루프 **RSI(Recursive Self-Improvement) 하네스(`atlas-harness`)** 1~4단계 구현, `samply`/Firefox Profiler 및 Valgrind DHAT 2축 프로파일 수집(`repo-atlas ingest-profile`), 그리고 `repo-atlas` 자체 도그푸딩으로 검증된 검증·패킹·그래프 비교 성능 개선을 담은 마이너 릴리스. `atlas-data`(`repo-atlas/1`)·`delta`·`packed` v4·C/C++ 파싱 캐시 `FORMAT 24`·번들 `libatlas_clang` 사이드카(`clang-v0.3.0`, ABI v3) 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-coverage/1` 유지. `repo-atlas-metrics/1`에 선택 필드 `memorySource`, `memory` (`allocBytes`, `allocPct`, `totalAllocPct?`, `peakLiveBytes?`, `peakLivePct?`, `blocks?`, `ambiguous?`), `memoryStats`를 추가함(읽는 데 필요한 가장 낮은 판: **`v0.5.0`**; 새 필드가 없는 기존 사이드카는 그대로 호환됨)
- **파싱 캐시**: `repo-atlas-cpp-cache/24` **유지**(실행 파일 해시가 캐시 키에 포함되어 새 버전 항목과 자동 분리됨)
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.5.0` 버전 bump 및 `atlas-model`/`atlas-engine` 개선에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지** — 재빌드·재다운로드 불필요
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.5.0`**으로 동기화

### 주요 변경 사항

- **폐루프 RSI 하네스 — Rust & C/C++ 런타임·메모리 최적화 (`atlas-harness`)**:
  - `atlas-harness run <repo> --config <rsi.toml>`(및 `--beam-width`, `--scope`, `--corpus`, `--control-bin`) 기반 다중 라운드 폐루프 최적화 엔진을 추가: 워크로드별 출력 바이트 동등성 골든 오라클, `hyperfine` + `perf stat` 명령어 수/벽시계 시간 및 `peak_rss` 다축 통계 게이트(`Mann-Whitney U`·부호 검정·Pareto 판정), 라운드 간 자동 재프로파일링, 실패·커밋 이력 레저(`log.jsonl`) 및 중단 복구(`--resume`)
  - **Macro 클러스터 계획 & Beam Search 토너먼트·스태킹 (`macro_plan.rs`, `beam.rs`)**: 호출 체인·모듈 클러스터·중복 함수군을 아우르는 Macro 후보 계획(`--scope micro|macro|hybrid`), 독립 git worktree 병렬 후보 평가(Beam Search 토너먼트)와 승자 기준선 위 비중첩 후보 연쇄 스태킹, 순환 복잡도/중첩 깊이/매개변수 회귀를 막는 복잡도 래칫 게이트 추가
  - **C/C++ RSI 지원 (`cpp.rs`, `gate.rs`, `beam.rs`)**: 암(arm)별 격리 CMake 빌드 디렉터리, 공유 빌드 경로 사전 거부, `ctest` 선택/전체 실행, `--no-ir` 델타 검증 및 정적 기준선 검증 추가
  - **과적합 방지 Holdout·격리 최종 검증·진단 고도화 (Phase 4)**:
    - 학습 워크로드와 분리된 비공개 Holdout 워크로드(`holdout = true`, `HOLDOUT_FAILED`)를 추가하고, 에이전트 프롬프트·재시도 피드백·레저에서 Holdout 세부 정보를 완전 차단하며 `workloads.json` 역할 고정 및 스태킹 재검증을 적용
    - `gate.final_verify` 격리 최종 검증을 추가해 `round0-bin` 대비 최종 HEAD를 새 프로세스 환경에서 재측정하고, `--resume` 시 `verify_fingerprint`가 일치하는 최신 검증 결과만 재빌드 없이 재생하며 `report`에 `timeMetric`, `## Workload details`, `## Final verification` 섹션을 출력
    - 직접 명령 `argv` 파싱과 `hyperfine` 셸 인용(Windows/POSIX)을 통일하고, 에이전트 비정상 종료 시 Stage 0 재시도, 2단계 누적 재시도 피드백(실행 완료 vs 지연 테스트 구분), 레저 `verify` 제외·연속 실패 `(×N)` 중복 제거·`strategy` 태그를 추가
    - 호출자 미귀속 CPU(`unattributed_cpu_pct`) 및 DHAT 할당 churn(`avgBytes`, `totalAllocPct`) 진단, 라운드 간 삭제 함수를 포함한 `ProfileDiff`를 컨텍스트 팩에 주입하고, CPU 트리아지 및 Macro 계획에서 직접 `self_pct > 0` 핫스팟을 `self_pct == 0` 래퍼보다 우선 정렬하도록 보정
- **2축 프로파일 수집 확장 (`atlas-cli`, `atlas-engine`)**:
  - `repo-atlas ingest-profile`에 `--format firefox`(`samply`/Firefox Profiler JSON), gzip 입력, 다중 `--input` 채널 평균, `dhat-rs`·Valgrind DHAT 힙 프로파일(`memory` 채널 및 중첩 C++ 소스 스팬/빌드 경로 정규화)을 추가하고, `atlas-cli`에 선택적 `dhat-heap` Cargo feature(`ATLAS_DHAT_OUT`)를 추가
- **`repo-atlas` 자체 성능 개선 (RSI 도그푸딩 반영 — `atlas-model`, `atlas-engine`, `atlas-pack`, `atlas-cli`)**:
  - 타입 기반 스트리밍 JSON 검증(`format.rs`, `diff_data.rs`, `mcp/tools/diff.rs`)과 `read_json_text` 불필요 복사 제거(`format.rs`, `build/snapshot.rs`, `run_build.rs`, `packed.rs`)
  - `Edge.sites` 역직렬화 초기 용량 축소(`Vec::with_capacity(1)`), `atlas-pack` gzip 워커 동시성 상한, `atlas_engine::graph_diff::edges_only` 핫패스 최적화

## v0.4.1 (2026-12-21)

`v0.4.0` 안정화 및 메모리·샤드 재사용 개선 릴리스. Windows VS 18(`MSVC 14.52+`) `STL1000` 호환성 수정, `--pch-warm` 이후 `--shard`·증분 빌드의 영구 PCH 재사용(신규 재빌드 0건), 단명 워커 기반 PCH 빌드와 유계 병렬 `Gather`를 통한 부모 프로세스 `pRss` 대폭 절감, 미사용 `S1`(`pch_bundle.rs`) 코드 제거 및 파싱 캐시 `FORMAT 24` 승격을 담았다. `libatlas_clang` 사이드카(`clang-v0.3.0`, ABI v3)와 `atlas-data`·`delta`·`packed` v4 외부 스키마는 그대로 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1` 유지. 추가·변경된 필드 없음
- **파싱 캐시**: `repo-atlas-cpp-cache/23` → **`repo-atlas-cpp-cache/24`**로 올림(`.r24`, magic `AC24`, 미사용 `VariantMeta.bundle_id` 제거). 업그레이드 직후 첫 C/C++ 빌드는 기존 캐시를 다시 파싱함(실행 파일 해시가 캐시 키에 포함되어 추가 무효화 비용은 없음). Windows에서는 C++ 단위에 `-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH`가 추가되어 기존 캐시·PCH도 한 번 새로 채워짐
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.4.1` 버전 bump에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (ABI v3) **유지** — 재빌드·재다운로드 불필요
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.4.1`**으로 동기화

### 주요 변경 사항

- **Windows VS 18 (`MSVC 14.52+`) `STL1000` 호환성 수정 (`atlas-cpp`)**:
  - `parse/args.rs`에서 MSVC ABI 대상 C++ 단위(마지막 driver `-target`/`--target=` 트리플 기준; `x86_64-pc-windows`·`x86_64-windows`·`x86_64-pc-win32` 축약형 포함, GNU/MinGW 제외; 미지정 시 Windows 호스트 기본값)에 `-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH`를 자동 주입해 번들 `clang-v0.3.0`(LLVM 21.1.8)으로 VS 18 STL 헤더를 파싱할 때 발생하던 `STL1000` 오류를 해결함
  - `-D`/`-U`, `-Xclang -D`/`-U`, `clang-cl` `/D`·`/U`로 사용자가 직접 지정한 경우에는 주입하지 않고 기존 설정을 보존함
- **`--pch-warm` 및 증분 빌드 영구 PCH 재사용 개선 (`atlas-cpp`, `atlas-cli`)**:
  - `pch::build_with`에 `BuildOpts.active` 마스크를 추가하고, `Inputs::warm` 및 증분 빌드가 전체 단위 목록 기준으로 그룹핑·계획(`cache::PchPlan`, `parse_cached_with_plan`)하도록 수정함(`run_workers`·`run_here` 양방향 인덱스 매핑, `--no-cache`·`--overlay`는 기존 동작 유지)
  - 활성 단위가 0개인 그룹은 임시 폴더 생성 전에 건너뛰고, 스토어 히트는 활성 단위가 없어도(`needed == 0`) 재사용하며, 스토어 미스 시 활성 단위가 2개 미만(`needed < 2`)이면 신규 PCH 컴파일을 생략함
  - `libgit2`(225 TU) `--pch-warm --fast-pch` 후 `--shard 0/4..3/4`(`mod`·`group` 모두)에서 신규 PCH 매니페스트 **0건**(6 → 6, mtime 불변) 및 최종 `atlas.json` 바이트 동일 확인
- **부모 프로세스 `pRss` 회귀 해소 및 웜 병렬성 개선 (`atlas-cpp`)**:
  - `WorkerCommand`가 있을 때 `libatlas_clang` PCH 컴파일을 단명 워커 프로세스(`PCH_BUILD_MAGIC` 1프레임 응답, `META` 없음, 공유 `pch_compile_args`)로 격리해 `libclang` PCH 빌드 힙이 부모 프로세스에 잔류하지 않도록 수정함(`run_workers`, `--pch-warm`; 통신 오류·실패 시 `kill` 후 `wait`로 자식 회수)
  - `gather::in_runs`를 `sync_channel(4)`·마지막 단위 조기 sender 해제·`r > 0` 임시 룩업 17개 필드 즉시 해제(`Gather::release_temp`)로 변경하고, `InOrder::in_runs`로 런별 독립 front를 전진시키며 캐시 히트를 런 간 인터리빙하고 순수 히트 로더와 `hit_window`를 `jobs.min(8)`로 제한함(`Out::Heads` 무제한 유지)
  - WSL Linux x64(`clang-v0.3.0` BOLT, `--jobs 16`, RocksDB 377 TU quiet A/B): `pch-warm --fast-pch` `pRss` **3,167 → 78 MB (−97.5%)** / wall `4.43 → 3.62s`, `warm --fast-pch` `pRss` **3,352 → 1,771 MB (−47.2%)** / wall `4.48 → 4.41s`, `10miss`(동일 10 TU) `pRss` **3,232 → 1,951 MB (−39.6%)** / wall `7.12 → 6.50s`(신규 PCH `v0.4.0` +4 vs `v0.4.1` 0), `1miss` `pRss` **2,873 → 1,749 MB (−39.1%)**, `--fast-pch --no-cache` `pRss` **4,528 → 1,965 MB (−56.6%)** / wall `27.95–29.60s`, `coldcache --fast-pch` `pRss` **4,664 → 2,095 MB (−55.1%)**. 8/8 비교 쌍 `atlas.json` 100% 바이트 동일
- **미사용 `S1` PCH 번들 코드 제거 및 캐시 `FORMAT 24` 승격 (`atlas-cpp`, `docs`)**:
  - 기본 비활성(`ON = false`)이던 `pch_bundle.rs`·`ATLAS_CPP_VERIFY_PCH_BUNDLE`·`ParseOpts.bundle`·`WorkerJob.bundle`·`Walker` `s1` 분기 및 미사용 `VariantMeta.bundle_id`를 제거하고 파싱 캐시를 `FORMAT 24`(`AC24`/`.r24`)로 올림
  - 기존 12개 PCH 회귀 픽스처(`root_filter_tests.rs`)는 일반 PCH vs 비-PCH/필터 동등성 회귀 테스트(`units_on_a_group_pch_are_the_same`)로 보존했으며, 배포된 `clang-v0.3.0` ABI v3(`atlas-clang/`, `crates/atlas-clang-ext/`)는 변경하지 않음

## v0.4.0 (2026-12-18)

C/C++ 색인 아키텍처 전반을 재설계해 콜드·증분·웜·분산 샤드 색인 속도를 크게 끌어올린 릴리스. `libatlas_clang` 사이드카를 ABI v3(`clang-v0.3.0`, 5/6 플랫폼 IR PGO + ThinLTO, Linux x64 `llvm-bolt`, macOS IR 크래시 수정)로 올리고, C/C++ 파싱 캐시를 바이너리 `FORMAT 23`(`.r23`, `lz4_flex` + `postcard`)·영구 PCH 저장소(`<cache_dir>-pch`)·병렬 Map-Reduce `Gather`·`validate_atlas(&Atlas)`로 전환했다. `atlas-data`·`delta`·`packed` v4 스키마 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1` 유지. 추가·변경된 필드 없음
- **파싱 캐시**: `repo-atlas-cpp-cache/22` → **`repo-atlas-cpp-cache/23`**으로 올림(`.r23` 바이너리 배치 `AC23`: `lz4_flex` + `postcard`, 변형별 상대 오프셋 시크 가능, 16바이트 원시 SHA-256 의존성 다이제스트). 업그레이드 직후 첫 C/C++ 빌드는 기존 캐시를 다시 파싱함. 영구 PCH 저장소는 형제 디렉터리 `<cache_dir>-pch`(`pch-cache/1`)에 두며 `--no-cache`·`--overlay`에서는 비활성
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.4.0` 버전 bump에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.3.0` (**ABI v2 → v3**; 구 ABI 1/2 및 호스트 `libclang` ABI 0 폴백 유지)
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.4.0`**으로 동기화
- **참고(`--fast-pch`, `--pch-warm`)**: 기본 빌드 출력은 `v0.3.15`와 100% 바이트 동일함. 옵트인 `--fast-pch`에서는 확장된 2단계 클러스터 PCH(`-fpch-instantiate-templates`) 안에서 인스턴스화된 일부 암묵적 소멸자 엣지(`via: "implicit dtor"`)가 `v0.3.15 --fast-pch`와 미세하게 달라질 수 있으며, `--pch-warm` 뒤 샤드 중 그룹 크기가 2 이상인 부분집합은 추가 PCH를 일부 빌드할 수 있음

### 주요 변경 사항

- **번들 `libclang` 사이드카 (`clang-v0.3.0`, ABI v3)**:
  - `atlas_clang_set_parse_opts`(`skip_file_decls`), `atlas_clang_set_decl_filter`(시스템 네임스페이스·`VisitDeclContext` pre-`decls_begin()` 필터, `SavedStreamPosition` PP pre-peek, `SkipPchFile`, `pinned_namespaces`), `atlas_clang_emit_active_ir_bin`(`AIR1` 바이너리 IR) 3개 심볼(`ATLAS_3`, 총 10 exports) 추가
  - `UnitIrEmitter.cpp`가 `ASTUnit::HSOpts`/`PPOpts` 대신 `Invocation` 폴백이 있는 `getAtlasHeaderSearchOpts()`/`getAtlasPreprocessorOpts()`를 쓰도록 수정해 macOS(`DebuggerKind::LLDB`)에서 발생하던 `CGDebugInfo::CreateCompileUnit` null 역참조 SIGSEGV를 해결하고, Linux/macOS `verify.py --native-smoke`에도 `AIR1` 방출 검증을 추가
  - 5/6 플랫폼 IR PGO + ThinLTO(`linux-x64`·`win32-x64`·`win32-arm64`·`darwin-arm64`·`darwin-x64`; `linux-arm64` ThinLTO), Linux `x64` post-link `llvm-bolt -instrument`(`-Wl,--emit-relocs`, `llvm-strip 19+`), Linux `-Wl,--icf=safe`·hidden visibility 적용. Windows `libclang.dll`은 정적 UCRT `/MT`를 유지하고 4스레드·AIR1·`FreeLibrary` 4시나리오 스모크를 추가
- **바이너리 파싱 캐시(`FORMAT 23`)·워커 IPC·직접 검증·할당자 (`atlas-cpp`, `atlas-model`, `atlas-cli`)**:
  - C/C++ 파싱 캐시를 `.r23`(`AC23`, `lz4_flex` + `postcard`)로 전환하고 `put_raw` 무재압축 저장·`--shard` head-only 0-디코드·16-shard `RwLock`·길이접두 바이너리 워커 IPC(경로 어댑터 포함)·`update` 조기 종료 및 스트리밍 delta 쓰기를 적용
  - `atlas-model`에 `serde_json::Value` DOM 없이 직접 검증하는 `validate_atlas(&Atlas)`를 추가하고, `cpp_build`에서 `par::both`로 검증과 JSON 쓰기를 병렬화했으며 `body_hash` 스트리밍 SHA-256을 적용(외부 JSON 검증 `read_checked`·MCP는 `validate(&Value)` 유지)
  - 워커당 차용 `ParseSession<'c>`(`Clang` 1회 로드, `LIBCLANG_NOTHREADS=1` + 16 MiB 워커 스레드), `cmakeFiles-v1` 성공 전용 configure 스탬프(`<build>/atlas-configure.json`, `GLOB` 제외), `FileCache`·`TuCache`·수치 배열 `init_list` 스킵, `Edge::visit_step_ctx`·유계 `Drops`·`OneOrMany<T>`·`FxHash*`·`par::map` 가중 청킹·`indirect`/`cli` 소유자 인터닝을 적용
  - `atlas-cli`에 `mimalloc` 전역 할당자 추가(Linux `override` 포함, Windows/macOS Rust 전용, `wasm32` 미포함)
- **영구 PCH·2단계 체인 PCH·강제 include 폴딩·CTest IR 사전 스킵 (`atlas-cpp`)**:
  - 형제 디렉터리 `<cache_dir>-pch`(`pch-cache/1`) 영구 PCH 저장소, 2단계 체인 PCH(`base → cluster`), 단일 패스 `scan_directives`, 배리어 없는 비매칭 TU 선행 발행, `-include`/`/FI` 강제 include 폴딩(원본 루트 유지), 설치 타깃 조건을 만족하는 CTest 전용 단위의 단조 IR 사전 스킵을 적용
  - ABI v3 `parse_opts`/`decl_filter`/`AIR1` 배선(참고: 워커 메모리 `PchBundle` 재사용은 레코드 완전성 재순회 비용 때문에 기본 비활성 유지, Direct-AST IR `engine=1` 실험은 CodeGen 패리티 한계 확인 후 제거하고 `engine=0` 단일 기본값 유지)
- **병렬 Map-Reduce `Gather` & 분산 `--shard` 확장 (`atlas-cpp`, `atlas-cli`)**:
  - 결합 모노이드(`FirstOf`) 기반 연속 청크 병렬 `Gather`를 추가해 `has_clean`·`decl_site`/`access` 순서를 보존하면서 웜/증분 `gather` 시간을 대폭 단축
  - `build`에 `--shard-by mod|group`(기본 `mod`)과 공유 PCH 사전 생성용 `--pch-warm` 옵션을 추가

## v0.3.15 (2026-12-17)

번들 `libclang` 사이드카(`clang-v0.2.2`)의 `UnitIrEmitter` 정리·Linux x64 2단계 PGO와 Go/Python/Tcl/TypeScript/Rust 추출기 및 크로스 랭귀지 브리지 색인 속도를 개선한 릴리스. `atlas-data`·`delta`·`packed` v4, C/C++ 파싱 캐시 `FORMAT 22`, `libatlas_clang` ABI v2 호환성은 모두 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1` 유지. 추가·변경된 필드 없음
- **파싱 캐시**: `repo-atlas-cpp-cache/22` 유지(C/C++ 캐시 키에 실행 파일 해시와 `libclang` 버전이 포함되어 새 버전 항목과 자동 분리됨)
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.3.15` 버전 bump에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.2.2` (ABI v2 유지). `UnitIrEmitter` 정리와 Linux x64 2단계 IR PGO를 반영함
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.15`**으로 동기화

### 주요 변경 사항

- **번들 `libclang` 사이드카 (`clang-v0.2.2`)**:
  - `UnitIrEmitter.cpp`에서 중복 `"vtable"` JSON 배열을 제거하고(`atlas-common`이 `cpp_tables`에서 복원), `llvm::DenseMap`·`llvm::StringRef`·`DILexicalBlockBase`·정렬된 `cpp_tables` 벡터로 전환. `ProfileNone`·`CoverageMapping = 0`·`DebugColumnInfo = 0`·`RelaxedAliasing = 1`을 설정해 `-fprofile-instr-generate -fcoverage-mapping`으로 컴파일된 TU 색인 시 null `CoverageSourceInfo` 역참조로 발생하던 SIGSEGV를 함께 수정
  - `atlas-clang/scripts/build.py`에 Linux 전용 `--pgo-gen` / `--pgo-use` 2단계 IR PGO 옵션을 추가하고, `atlas-clang/pgo/` 자체 C++17 학습 코퍼스·`ctypes` 드라이버를 `.github/workflows/build-clang-sidecar.yml`에 연결(Linux `x64` 2단계 PGO + ThinLTO; `linux-arm64`·`macos`·`windows` 기존 유지). `atlas-clang/scripts/verify.py --native-smoke`에 Windows `FreeLibrary` 후 프로세스 정상 종료 검증을 추가(참고: LLVM 21.1.8의 `LLVM_ENABLE_RPMALLOC`은 정적 `LLVMSupport`에서 `BUILD_DYNAMIC_LINK` 없이 FLS 소멸자를 등록해 `libclang.dll` `FreeLibrary` 후 종료 시 `0xC0000005`를 일으켜 제외)
- **TypeScript/JavaScript (`atlas-ts`)**: `to_estree_json` → `serde_json::Value` 왕복을 제거하고 파일별 `oxc_allocator::Allocator` 스코프 안에서 `Send` 소유 ESTree 형태 `Node`(`crates/atlas-ts/src/ast.rs`)로 직접 lowering한 뒤 `par::map`(파일 크기 가중)으로 병렬 파싱. `read_dir`에서 `package.json`이 있을 때만 읽고, `oxc_ast`의 `serialize` feature(`oxc_estree`)와 `serde_json` `unbounded_depth`를 제거. JSONC `tsconfig.json`·별칭·JSDoc·단독 서로게이트(`U+FFFD`)·깊은 AST 안전성을 유지하며, 기존 `serde_json` 왕복에서 `number out of range`로 실패하던 무한대 숫자 리터럴(`1e999`)도 정상 처리
- **Go / Python / Tcl (`atlas-go`, `atlas-py`, `atlas-tcl`)**:
  - **Go**: 기존 symlink `is_dir`/`is_file` 및 정렬 순서를 유지한 `par::map` 병렬 파싱, `fs::canonicalize(root)` 1회 끌어올림, 인터페이스 매칭에 메서드 → 타입 역인덱스 적용
  - **Python**: `par::map` 병렬 읽기·파싱(경고 경로 순서 보존), `String::from_utf8` 우선 변환 + lossy 폴백, `<module>` 정의를 `!collect && executed`로 제한
  - **Tcl**: `.git` 전용 제외 목록을 유지한 `par::map` 병렬 읽기·파싱, `braced_value()` `Cow<'a, str>` 무할당, `ns_vars` `BTreeMap` 범위 스캔(`key(`..`key)`), `lookup_qualified` 조기 반환으로 `seen` 할당 지연, `matches_glob` 메모이제이션
- **Rust 추출기·MIR 캐시 (`atlas-cli`, `atlas-extract`)**:
  - 체크아웃 내부 `target_dir`에 한해 `fixed_wrapper`와 `<target_dir>/atlas-mir/<unit>.{mir,meta}`(`rmeta` SHA-256·`rustc -vV`·`MIR_FORMAT`) 영구 사이드카를 유지해 `--no-ir` 실행 시 Cargo 캐시 무효화를 방지(사이드카 누락·손상 시 temp wrapper로 자동 재방출, `history --jobs` 등 외부 공유 `target_dir`은 기존 temp wrapper 유지)
  - `Workspace::load_with_metadata`로 `cargo metadata` 결과를 `check_features`·`mir::artifacts::build_dirs`가 공유하고, `ra`·버전·`!cache_hit` 일치 시 speculative `probe_build_env`를 재사용
  - Rust 빌드에 옵트인 `--cache-dir`를 허용(기본 OFF·클린 트리 전용 정책 유지, `--no-cache`는 계속 거부)
  - `test_deps.rs` `is_serde_item` 문자열 게이트·`par::map` 병렬 수집·`TestOnly` `helper_refs` 메모이제이션과 `candidates.rs` `extern` 게이트·`invalidate_current_thread_spans()` 추가
- **크로스 랭귀지 브리지 (`atlas-cli`, `atlas-common`)**: `par::run_sequential` 추가. Tcl 브리지를 `commands`/`evals`/`test_globs && !tcl.is_empty()`로 게이트하되 `apply_cpp_surfaces`는 항상 실행해 `app_var`/`message` surface를 유지. `ctypes` 전용 Python 브리지에 `.py` 사전 스캔 게이트(읽기 오류 시 전체 파싱)를 추가. 2개 이상 활성화된 브리지는 `par::both`로 동시 빌드 후 `tcl → surfaces → py → ts` 고정 순서로 병합(0~1개 활성 시 내부 `par::map` 병렬성 유지). `merge_ts`의 `tauri_bridges`를 이름 → ID 목록 `HashMap` 인덱스로 전환
- **C/C++ 워커 중단 수정 (`atlas-cpp`)**: `run_worker`에서 한 워커가 실패해 큐를 중단(`stop`)했을 때 아직 오류를 만나지 않은 형제 워커가 `child.kill()`을 건너뛰고 `child.wait()`에서 대기하던 경합을 수정(실패 워커의 오류를 가리지 않도록 즉시 종료 후 `Ok(None)` 반환)

## v0.3.14 (2026-12-17)

C/C++ 콜드·증분·샤드 색인 속도와 메모리 상한을 전반적으로 개선한 릴리스. `atlas-data`·`delta`·`packed` v4와 `libatlas_clang` ABI v2 호환성은 유지한다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1`, `repo-atlas-delta/1` 유지. 추가·변경된 필드 없음(`build --report`가 쓰는 C/C++ 빌드 보고서에는 선택 필드 `libclangPath`, `libclangAbi`가 추가됨)
- **파싱 캐시**: `repo-atlas-cpp-cache/21` → **`repo-atlas-cpp-cache/22`**로 올림(NDJSON-in-gzip 배치, 변형 SHA-256 `id` 매칭, 64-way 줄무늬 잠금 기반 병렬 저장). 업그레이드 직후 첫 C/C++ 빌드는 기존 캐시를 다시 파싱함
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.3.14` 버전 bump에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.2.1` (ABI v2 유지). 6개 플랫폼 ThinLTO와 `RootFilter` 룩업 테이블을 반영함
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.14`**으로 동기화

### 주요 변경 사항

- **번들 사이드카 및 백엔드 진단**: `clang-v0.2.1`에 6개 플랫폼 ThinLTO와 `RootFilter` `constexpr` 룩업 테이블을 적용하고 `linux-x64` 워크플로를 `manylinux_2_28` sysroot + `clang`/`lld`/`ninja`로 전환. 빌드 보고서와 출력에 `libclangPath`·`libclangAbi`를 표시하고 번들 사이드카가 호스트 `LIBCLANG_PATH`로 가려질 때 경고를 1회 출력. 빈 `LIBCLANG_PATH`를 미설정으로 취급하고 Linux `libclang.so.1` 폴백을 보강
- **C/C++ 파싱 캐시(`FORMAT 22`)·워커 IPC·스케줄러**: `atlas-cpp` 압축을 `flate2/zlib-rs`로 전환(`atlas-wasm`은 `miniz_oxide` 유지). 워커가 `ReplyHead`와 `includes` 없는 원시 `Tu` 2줄을 쓰도록 바꿔 재직렬화와 `--shard` 워밍 시 부모 프로세스의 `Tu` 역직렬화를 제거. `check_meta` 선행 조회와 지연 `load_variant`, LPT 최대 힙 + 유계 윈도우(캐시 히트·쓰기 `(2 * jobs).max(4)`, 파싱 미스 `(8 * jobs).max(4)`), 유계 병렬 캐시 쓰기 풀, 오류 시 즉시 중단 및 자식 프로세스 종료(`child.kill()` 후 `wait()`)를 적용
- **PCH·인자 정규화·`update --fast-pch`**: `pch::build_with`에 `jobs` 한도 공유 세마포어를 두고 `cluster.rs` 고정점 매크로 격리 필터와 꺾쇠 포함 순서를 보강. `parse/args.rs`에서 심볼릭 링크를 보존하는 경로 절대화와 `-Xclang`/2-토큰 인자 유지를 적용. `update`에 `--fast-pch`를 추가하고 `libclang` 재실행 전 `BaseHead` 피크와 C/C++ 기준 데이터 지연 로드를 적용
- **AST 순회·병합·조립·CLI 최적화**: `conds.rs`·`calls.rs`·`refs.rs`의 v0.3.12·v0.3.13 순회 회귀(`else_branch`, `DeleteExpr`, 지연 `text_of`, 빈 가드를 유지한 `cond_at` 정리, `callee` 접근 캐시)와 `tests_api::scanner`·`cli::scan`의 불필요한 `tokenize()`를 정리. `merge.rs` `SeenUnits` 비트셋·지연 `kept_*`·`Gather::into_parts`, `context`/`placement`/`records`/`tests_api` 사전 인덱싱·중복 제거·병렬 해시, `SharedFileApi` 단일 파싱 및 `git_state` 병렬 조회, `history` 스트리밍 `Append`, `delta.rs` 차용 엣지 맵, 256 KiB `BufWriter` 스트리밍 직렬화, `validate/replay.rs` 단일 패스 엣지 배치 삭제를 반영

## v0.3.13 (2026-12-17)

번들 사이드카(`libatlas_clang` LLVM 21.1.8) 대신 호스트 `libclang 17/18`(LLVM 19 이전)을 사용할 때 매크로 본문 안의 C/C++ 분기 조건(`if`/`else`)이 잘못 추출되던 문제를 수정한 패치 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음
- **파싱 캐시**: `repo-atlas-cpp-cache/21` 유지(캐시 키에 실행 파일 해시와 `libclang` 버전이 포함되어 구 버전 항목과 자동 분리됨)
- **묶은 형식(`packed`)**: 판 **4 유지**(`viewer/dist/atlas.wasm`은 `0.3.13` 버전 bump에 맞춰 재빌드됨)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.2.0` (ABI v2) 변경 없음
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.13`**으로 동기화

### 주요 변경 사항

- **LLVM 19 이전 `libclang` 매크로 분기 조건 처리 보강 (`crates/atlas-cpp/src/parse/conds.rs`, `tests/agent_investigation.rs`)**:
  - LLVM 19 이전 `libclang`이 매크로 본문 `Stmt`/`Expr`의 `spelling_location`을 호출 지점의 `file_location`으로 접는 경우를 `spans_macro_node`로 걸러, 매크로 이름이나 잘린 조각(`#define GUARD if (ready) a();`의 `[GUARD]`, `#define IF_AND2(x) if ((x) && ready) a();`)이 `cond`로 기록되지 않도록 수정
  - `else_branch`가 별도 매크로 본문 `spelling_location`(`spelled_apart`) 또는 매크로 인자 밖의 오름차순 `file_location`을 확인할 수 있을 때만 `Some(false)`를 반환하도록 보강해, 매크로 `if`/`else` 두 분기가 같은 호출 오프셋으로 겹치는 `libclang < 19`에서 `else` 분기가 `then`으로 오분류되는 대신 가드를 생략(`None`)하도록 수정
  - 단일 매크로 `if`(`IF_ONLY`, 모든 `libclang` 버전에서 조건 유지) 및 `IF_AND2` 회귀 테스트 추가

## v0.3.12 (2026-12-16)

대규모 부분 색인 C/C++ 저장소에서의 에이전트 조사 흐름을 개선한 릴리스. 두 함수 간 최단 경로와 정적 분기 조건(`atlas_path`), 저장소 내부 미색인·외부 호출 분리 집계, `atlas_refs`의 `write`/`may_write` 구분, `mcp --repo` 파일 단위 `freshness`, `atlas_trace` 일괄 조회·필터·`compact` 모드를 추가했다.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 선택 필드 4개(`Atlas.fileHashes`, `Function.unindexedCalls`, `Function.externalCalls`, `CallSite.cond`)와 `RefUse.access` 비트 `4`(`may_write`, 유효 범위 `0..=7`), `AtlasDelta.fileHashes` 추가. 이 필드가 없는 기존 데이터는 그대로 읽히고, 새 필드가 들어 있는 데이터·delta를 읽으려면 **`v0.3.12` 이상**이 필요함(`viewer/dist/atlas.wasm`도 함께 재빌드됨)
- **파싱 캐시**: `repo-atlas-cpp-cache/20` → **`repo-atlas-cpp-cache/21`**로 올림(`Call.cond`/`external`/`generated`, `Def.cond_at`/`external_at`, `may_write` 반영). 업그레이드 직후 첫 C/C++ 빌드는 기존 캐시를 다시 파싱함
- **묶은 형식(`packed`)**: 판 **4 유지**(`fileHashes`, `unindexedCalls`, `externalCalls`는 뷰어 미사용 메타데이터로 패킹 시 제외)
- **번들 `libclang` 사이드카**: `@bitefoundry/repo-atlas-clang-*@0.2.0` (ABI v2) 변경 없음
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.12`**으로 동기화

### 주요 변경 사항

- **`atlas_path` 및 C/C++ 정적 분기 조건 (`crates/atlas-cpp/src/parse/conds.rs`, `atlas-engine`, `atlas-cli`)**:
  - 11번째 읽기 전용 MCP 도구 `atlas_path(from, to, direct_only?, compact?)` 추가(`View::path_between`으로 호출 문맥 `ctx` 포함 최단 경로 반환, `conditionKind: "static_syntax"`, `conditions[]`에 엣지 공통 조건 `all_sites`와 지점 고유 조건 `site`를 함께 표시)
  - C/C++ 호출 수집을 AST 재귀 순회로 전환해 `if`/`else`/`else if`(C++17 초기화 문과 조건 `VarDecl` 포함), `switch`/`case`(중첩 레이블·fallthrough·GNU 범위·`default`), `?:`의 가드를 `CallSite.cond`와 `Edge.cond`(지점·TU 순서 독립 교집합)에 기록하고 위치 있는 간접/콜백 호출에도 `cond_at`으로 전파
  - `--no-code`에서도 기존 Rust 동작과 동일하게 엣지·지점의 `cond` 문자열은 유지
- **미색인·외부 호출 분리 집계 및 완전성 (`crates/atlas-cpp`, `crates/atlas-cli`)**:
  - `Function.unindexedCalls`(저장소 내부 선언이지만 그래프 엣지가 없는 호출, 자기 호출·컴파일러 기본/내장 함수·`mono_ir` 복원 지점·테스트 TU 제외)와 `Function.externalCalls`(저장소 밖 선언 호출, 저장소 내 재정의로 풀린 외부 가상 호출·테스트 TU 제외) 추가
  - `completeness`가 `unresolvedCalls`, `indirectCalls`, `unindexedCalls` 셋을 모두 보도록 갱신(`externalCalls`는 별도 집계). `atlas_trace`의 `outbound`, `direction: "inbound"` 시 `target.outboundCompleteness`, `atlas_path`의 `steps`, 일괄 조회의 `targets`·`neighbor`에 불완전성 정보를 일관되게 노출
- **`atlas_refs` `write` vs `may_write` 구분 (`crates/atlas-cpp/src/refs.rs`, `atlas-engine`, `atlas-cli`, `atlas-harness`)**:
  - 직접 대입·복합 대입·증감·오버로드된 멤버 대입/증감 연산자는 `write`(`read|write`)로 유지하고, non-`const` `T*`/`T&` 인자 전달과 `&x`는 `may_write`(비트 `4`)로 분리. `const T*`/`const T&` 인자(`peek(&g)`)는 `read`로 유지하고 `const_cast`를 통과시켜 처리
  - `atlas_refs`에 `access: "may_write"`, `counts.mayWrites`, `file_prefix` 추가(`atlas_smells`의 `global_state`는 확정 쓰기 `2`만 유지)
- **`mcp --repo` 파일 단위 `freshness` 및 tip 스냅샷 정렬 (`crates/atlas-common`, `atlas-cpp`, `atlas-engine`, `atlas-cli`)**:
  - `SourceReader::finish_with_digests`로 C/C++ 빌드가 실제 읽은 바이트의 SHA-256 앞 32자(`fileHashes`)를 기록(읽기 중 변경 시 `None`, `--include-root` 접두어 제외)
  - `history::extend_with_tip_tests`가 `fileHashes`·`refs`·`compileConfig`를 마지막 커밋 기준으로 갱신하고, `AtlasDelta`의 비교·적용을 tip 스냅샷 기준으로 정렬
  - `repo-atlas mcp --repo <dir>` 추가: 시작 시 경로를 정규화하고, `atlas_search`·`atlas_trace`·`atlas_path`·`atlas_symbol`·`atlas_refs` 응답에서 호출 단위 중복 제거(`seen`)로 `unchanged` / `modified` / `unknown` 표시(`Component::Normal` + canonical 루트 경계 검사로 `..`·절대경로·symlink/junction 탈출 차단)
- **`atlas_trace` 일괄 조회·필터·`compact` 모드 (`crates/atlas-cli/src/mcp/tools/trace.rs`, `page.rs`, `docs/`)**:
  - `targets`(이웃별 그룹화 `mode: "batch_neighbors"`, `viaTargets`, `notFound`, `hasIncomplete`, 엣지에서 이웃 끝만 생략해 대상 끝 유지), `direction`(`both`/`inbound`/`outbound`), `file_prefix`, `compact: true`(완전성·카운트·`freshness`·`cond`·`sites[].line`/`cond`는 항상 보존) 추가
  - `docs/DATA-SCHEMA.md`, `docs/skills/repo-atlas/SKILL.md`, `README.md`, `npm/repo-atlas/README.md`, MCP `initialize` `instructions` 갱신

## v0.3.11 (2026-12-14)

번들 `libatlas_clang` ABI v2(`@bitefoundry/repo-atlas-clang-*@0.2.0`)에서 프로젝트 PCH 환경의 인라인·템플릿 `UnitIr` 누락을 수정하고, 기본 `build`에 무손실 재귀 선두 접두어 PCH를, 대규모 C/C++ 저장소용 opt-in `--fast-pch` 클러스터 PCH를 추가한 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지. 캐시 솔트에 `atlas-abi={abi}`와 `fast_pch` 플래그가 포함되므로 ABI v1 ↔ v2 및 기본 `build` ↔ `--fast-pch` 캐시 엔트리는 서로 격리됨
- **묶은 형식(`packed`)**: 판 **4 유지**
- **번들 `libclang` 사이드카 (`@bitefoundry/repo-atlas-clang-*@0.2.0`)**: 6개 플랫폼(`linux-x64`/`arm64` glibc ≤ 2.28, `win32-x64`/`arm64` static `/MT`, `darwin-arm64`/`x64`)에 ABI v2 사이드카가 자동 설치됨. `atlas-clang-ext`는 ABI v1·v2를 모두 로드하되, ABI v1 사이드카에서는 IR ON 상태의 `--fast-pch` 클러스터 PCH를 안전하게 비활성화함
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.11`**으로 동기화

### 주요 변경 사항

- **`libatlas_clang` ABI v2 프로젝트 PCH `UnitIr` 수정 (`atlas-clang/`, `crates/atlas-clang-ext`, `crates/atlas-cpp`)**:
  - `AtlasRecorderConsumer`가 파싱 종료 직후의 후기 `HandleInterestingDecl`/`HandleVTable`을 보존하고, `UnitIrEmitter`가 `ScopedReaderConsumer`로 `Reader->StartTranslationUnit(Gen.get())`을 연결·복구하도록 수정해 `-fpch-instantiate-templates` 프로젝트 PCH에서도 자유 `inline`/템플릿 함수의 `mono_ir` 엣지가 100% 유지되도록 해결
- **기본 `build` 무손실 재귀 선두 접두어 PCH (`crates/atlas-cpp/src/pch/prefix.rs`)**:
  - 무선언·무매크로 가드 래퍼 헤더를 깊이 ≤ 4까지 exact-preorder 추적해 공통 엄브렐라 헤더를 자동 공유하고, PCH 생성 후 `filter_safe_wrappers`로 래퍼 순환·가드 매크로 누출을 차단
  - Linux x64 기준 `libgit2`(225 C TU, `--jobs 16 --no-cache`) 기본 `build` `parse` `~3.19s → 1.17s` (**2.7×**), `atlas.json` 100.000% 완전 일치
- **Opt-in `--fast-pch` / `[cpp] fast_pch = true` 클러스터 PCH (`crates/atlas-cpp/src/pch/cluster.rs`, `pch/mod.rs`, `worker.rs`, `crates/atlas-cli`)**:
  - 비트셋 상향 병합(슬롯 비용 `4 MB`, 최대 8클러스터, 최소 3 TU / 64 KB) + 클러스터별 비공개 언가드 헬퍼(`filter_unguarded_direct`)·매크로 격리(`filter_macro_isolated`) 필터로 공통 프로젝트 헤더 클러스터 PCH를 병렬(최대 4스레드) 생성
  - 클러스터 PCH 적용 중 컴파일 오류가 발생한 TU는 원본 비-PCH `Unit`으로 1회 자동 재시도(`apply_includes` 미적용)
  - Linux x64 기준 RocksDB(377 TU, `--jobs 16 --no-cache`) `IR ON` `parse 50.17s → 33.12s` (**1.51×**, `libclang 1.86×`, 18,155 함수·90,893 엣지 중 누락 0건), `--no-ir` `parse 43.57s → 29.64s` (**1.47×**, `libclang 1.75×`, 누락 0건)

## v0.3.10 (2026-12-14)

번들 단일 패스 `libatlas_clang` 사이드카(LLVM 21.1.8, 6개 플랫폼 자동 설치)와 PCH 루트 필터(`atlas_clang_set_root_filter`)를 도입해, 호스트 LLVM 설치 없이도 C/C++ 콜드 색인을 2× 이상 가속한 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지
- **묶은 형식(`packed`)**: 판 **4 유지**
- **번들 `libclang` 사이드카 (`@bitefoundry/repo-atlas-clang-*@0.1.0`)**: `@bitefoundry/repo-atlas`의 `optionalDependencies`로 6개 플랫폼(Linux x64/arm64 `glibc 2.25`·static `libstdc++`/`libgcc`, Windows x64/arm64 static `/MT`, macOS arm64/x64)에 자동 설치됨. 호스트 LLVM/`clang`/`clang++` 없이도 동작하며, 사용자가 `LIBCLANG_PATH`를 명시하거나 사이드카가 없는 환경에서는 기존 호스트 `libclang` 경로로 자동 폴백함
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.10`**으로 동기화

### 주요 변경 사항

- **단일 패스 인메모리 IR 방출 및 인프로세스 PCH (`atlas-clang/`, `crates/atlas-clang-ext`, `crates/atlas-cpp`)**:
  - `libclang` 드롭인 확장(`atlas_clang_emit_active_ir`)으로 파싱 중 Sema 이벤트를 기록한 뒤 살아있는 `ASTUnit`에서 직접 LLVM IR을 방출해, TU당 외부 `clang`/`clang++` 재파싱 프로세스 생성을 제거 (Linux x64 동일 LLVM 21.1.8 기준 RocksDB IR ON wall `148.55s → 69.95s` **2.12×**, `mono_ir` `1,107s → 65s` **16.97×** 단축, 18,155 함수 100% 동치)
  - `atlas_clang_build_pch` 및 번들 리소스 헤더(`atlas_clang_resource_dir`)로 외부 컴파일러 프로세스 없이 동일 Clang 버전으로 System/Prefix PCH를 인프로세스 생성
  - `crates/atlas-cpp`의 `#![forbid(unsafe_code)]`를 유지하고 FFI 경계를 `crates/atlas-clang-ext`(`#![deny(unsafe_code)]`)로 격리
- **PCH `walk` 역직렬화 및 루트 FFI 필터 (`atlas_clang_set_root_filter`)**:
  - `ASTUnit::visitAtlasExternalTULexicalDecls`와 `AtlasLoadedPpMode`(`Full` / `SkipSystem` / `SkipAll`)·직전 파일 오프셋 구간 캐시로 PCH 내부의 닫힌 외부 시스템 선언과 매크로 정의·시스템 매크로 확장을 역직렬화 및 FFI 전달 전에 제거
  - Linux x64 기준 Prefix PCH C `walk` **4.14×**(`0.71s → 0.17s`), Prefix PCH C++ `walk` **1.70×~2.09×**(FFI 콜백 `-99.1%`), RocksDB `column_family.cc` `root_visit` **5.86×**(FFI 콜백 `-93.2%`), 5개 스위트 전량 `atlas.json` 100.000% 바이트 동치
- **6개 플랫폼 사이드카 CI 및 npm 패키징 (`.github/workflows/build-clang-sidecar.yml`, `scripts/stage-npm-clang.mjs`, `npm/repo-atlas/bin/run.js`)**:
  - `clang-v*` 태그로 6개 플랫폼 `libatlas_clang` 빌드·검증(AlmaLinux 8 `dlopen()` 스모크 포함)·GitHub Release·npm OIDC 자동 배포 파이프라인 추가
  - npm 런처(`npm/repo-atlas/bin/run.js`)가 설치된 `@bitefoundry/repo-atlas-clang-*`의 라이브러리 경로를 `ATLAS_BUNDLED_LIBCLANG_PATH`로 자동 연결

## v0.3.9 (2026-12-13)

C/C++ 콜드 색인에서 PCH 공유 범위 확대(언어/서브디렉터리 정규화, 순수 C PCH, 선두 공통 `#include` Prefix PCH)와 `libclang` AST 횡단 최적화를 적용한 패치 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지
- **묶은 형식(`packed`)**: 판 **4 유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.9`**으로 동기화하고 삭제된 `SpaceGrotesk-latin.woff2` 참조를 `desktop/build.rs`에서 정리

### 주요 변경 사항

- **PCH 언어·서브디렉터리 정규화 및 순수 C PCH (`crates/atlas-cpp`)**:
  - `-x c++`/`-x c` 플래그가 붙은 번역 단위도 PCH 그룹에서 제외하지 않고 언어별(`-x c++-header` / `-x c-header`)로 공유하도록 개선
  - `-isystem`/`-iquote`/`-idirafter` 붙임 인자를 정규화하고, 상대 경로 인자가 남지 않은 경우 `directory`가 다른 서브디렉터리 번역 단위끼리도 같은 PCH를 공유하도록 개선 (`-x c++` + 59개 서브디렉터리 RocksDB 기준 `libclang` 1.59× / wall 1.24× 단축)
  - `-idirafter` 검색 경로 반영 및 `Scope` 경로 기반 `is_in_scope` 판정으로 `-isystem`으로 들어온 저장소 헤더를 외부 전용 PCH로 오판하지 않도록 보강
  - Windows MSVC 환경(`-resource-dir` 미지정)에서 `windows.h`/`intrin.h` 없이 소형 libc 헤더만 담긴 C System PCH가 Clang `<intrin.h>` 파싱 비용을 유발하지 않도록 가드 추가
- **선두 공통 `#include` Prefix PCH (`crates/atlas-cpp`)**:
  - 번역 단위 선두에 주석·공백 외 선행 컨텍스트 변경 없이 반복되는 guarded(`#pragma once` 또는 전 파일 `#ifndef` 가드) 프로젝트/시스템 헤더 접두사를 verbatim 공유 PCH로 자동 생성
- **`libclang` 횡단 및 외부 C PCH 선언 스킵 (`crates/atlas-cpp`)**:
  - 순수 C 외부-only PCH에 `excludeDeclarationsFromPCH`를 적용해 대형 시스템 헤더(`<windows.h>` 등)의 횡단·역직렬화 비용을 제거 (128 TU `<windows.h>` 기준 wall 3.65×, `libclang` 28.45×, `walk` 20.60× 단축)
  - `root.visit_children` 단계에서 비-컨테이너 외부 시스템 선언을 1패스로 선제 필터링해 후처리 패스(`walk`/`indirect`/`tests_api`/`tcl`/`py`/`http`) 비용 절감 (`libgit2` 후처리 1.54×, RocksDB IR ON 후처리 1.11× 단축)

## v0.3.8 (2026-12-13)

사내 make 래퍼·C++ 드라이버 `.c` 컴파일·커맨드 없는 라이브러리·Perforce 및 대규모 분할 색인 실사용자 피드백 6건을 반영한 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. `repo.library` 선택 필드를 추가(additive-optional, 없으면 생략되어 기존 데이터와 바이트 동치). `repo.library: true`인 데이터를 읽고 검증하려면 `v0.3.8` 이상이 필요함
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지
- **묶은 형식(`packed`)**: 판 **4 유지** (`viewer/dist/` 재빌드 포함)
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.8`**으로 동기화

### 주요 변경 사항

- **C++ 드라이버 `.c` 자동 C++ 파싱 및 `[cpp] force_cpp` (`crates/atlas-cpp`)**:
  - 기존 `compile_commands.json`의 앞단 래퍼(`env`, `FOO=bar`, `ccache`, `sccache`, `distcc`, `libtool --mode=…`)를 제거해 실제 컴파일러를 식별하고 여분 토큰으로 인한 `CXError`를 방지
  - 명령에 명시적 `-x`가 없고 `.c` 파일을 `g++`·`c++`·`clang++`(접두사/버전 접미사 포함) 또는 `--driver-mode=g++`로 컴파일할 때 `-x c++`를 자동 주입 (`clang++ --driver-mode=cl`의 기본 C 입력은 `-x c`로 보존)
  - 비표준 사내 드라이버용 `atlas.toml` `[cpp] force_cpp = true` 추가 (`-fno-delayed-template-parsing`, 리소스 디렉터리·VFS C++ 표본 프로브까지 일관 적용)
- **`cdb generate --dir-marker` 및 디렉터리 이동 미감지 경고 (`crates/atlas-cpp`, `crates/atlas-cli`)**:
  - `repo-atlas cdb generate --dir-marker <REGEX>` 추가: 캡처 그룹 1에서 따옴표를 제거한 뒤 `--cwd`(기본 `<root>`) 기준 상대 경로로 작업 디렉터리를 추적
  - `GenerateReport`에 `dirChanges`와 조건부 `warnings`를 추가해 디렉터리 이동 표시가 0건인 상대 경로 로그에 stderr 경고를 출력
- **실패 번역 단위(`failedUnits`) clang 진단 및 비율 요약 (`crates/atlas-cpp`)**:
  - `libclang` 파싱 실패 시 `failedUnits`에 유효 언어(`lang`), 컴파일 DB 드라이버(`driver`), 그리고 `clang -fsyntax-only`의 첫 `error:`/`fatal error:` 줄을 함께 기록
  - `build` 텍스트 요약에 실패 비율과 처음 5건(초과 시 생략 건수 및 `--report` 안내)을 표시
- **라이브러리 모드 (`--library` / `[repo] library = true`) 및 HTML 뷰어 빈 커맨드 대응 (`atlas-model`, `atlas-engine`, `atlas-cli`, `viewer/`)**:
  - 외부 커맨드가 없는 라이브러리 색인 시 `cmd_none`을 `ERROR` 대신 `WARN`으로 낮춰 `build`(종료 코드 0)·`pack`·`mcp`·`update`가 정상 동작하도록 지원
  - `repo.library == true`이고 커맨드가 0개일 때 `atlas_smells`에서 무의미한 `unreached` 스멜을 생략
  - 오프라인 HTML 뷰어가 커맨드 0개 데이터를 크래시 없이 전체 지도(`all`)·검색·인스펙터로 열도록 수정하고 `viewer/dist/` 재빌드
- **문서 보강 (`docs/BUILD-GUIDE.md`, `docs/DATA-SCHEMA.md`, `npm/repo-atlas/README.md`)**:
  - Perforce(비-git VCS) 지원 범위 및 `ingest-history --format p4|json` 스키마·예시 정리
  - 대규모 분할 색인(`--shard K/N`), 타 경로 워크스페이스 간 캐시 공유 조건, 스파스 뷰(`--symlinks keep` + `--include-root`), `gate --max-unit-errors`, 수동 진입점(`[[commands]]`, `[[cpp.command_registrars]]`) 가이드 보강

## v0.3.7 (2026-12-13)

AlmaLinux 8 / RHEL 8(`glibc 2.28`) 지원을 위한 Linux 릴리스 빌드 타깃 하향 및 자동 검증 파이프라인을 추가한 패치 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지
- **묶은 형식(`packed`)**: 판 **4 유지**
- **Linux 최소 glibc**: `2.35` → **`2.28`** (AlmaLinux 8 / RHEL 8 / Rocky Linux 8+ 지원, 호스트 `libclang.so` 동적 로드 유지)
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.7`**으로 동기화

### 주요 변경 사항

- **AlmaLinux 8 / GLIBC 2.28 Linux 프리빌드 지원 (`.github/workflows/release.yml`, `scripts/verify-glibc.mjs`)**:
  - `x86_64-unknown-linux-gnu`·`aarch64-unknown-linux-gnu` 릴리스 빌드를 `cargo-zigbuild` (`--target *.2.28`)로 전환
  - 릴리스 파이프라인에 `scripts/verify-glibc.mjs --max 2.28` ELF 심볼 상한 검증과 `almalinux:8` Docker 컨테이너 실행·인덱싱 스모크 테스트 추가
  - Linux `libclang` 미탐지 안내(`crates/atlas-cpp/src/libclang.rs`) 및 OS 지원 문서에 AlmaLinux/RHEL `dnf install clang-libs` 경로 추가

## v0.3.6 (2026-12-13)

`v0.3.5` 이후 HTML 뷰어 리디자인(한·영 전환 및 인버트 테마), 전 워크스페이스 기술부채 분해(`atlas-common` 신설, 파일 `< 1,000L` · 함수 `CCN < 15` · `god_function == 0`), 6종 플랫폼 `@bitefoundry/repo-atlas` npm 프리빌드 배포 파이프라인을 묶은 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음(`v0.3.5` 데이터와 바이트 동치 검증 통과)
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지
- **묶은 형식(`packed`)**: 판 **4 유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 **`0.3.6`**으로 동기화

### 주요 변경 사항

- **6종 플랫폼 `@bitefoundry/repo-atlas` npm 프리빌드 배포**:
  - `linux-x64`, `linux-arm64`, `win32-x64`, `win32-arm64`, `darwin-arm64`, `darwin-x64`용 `optionalDependencies` 플랫폼 패키지 및 `repo-atlas`·`atlas-harness` 래퍼 심(`npm/repo-atlas/`, `scripts/stage-npm.mjs`) 추가
  - `.github/workflows/release.yml` 6종 크로스 빌드 매트릭스 및 OIDC Trusted Publishing 기반 npm 자동 발행 구성
  - 자체 바이너리 라이선스(`LICENSE`) 추가 (개인·학습·오픈소스·사내 업무 사용 무료, 재배포·재판매·SaaS 금지)
- **HTML 뷰어 리디자인 (`viewer/`)**:
  - 편집적(editorial) 밀도 개선, KO/EN 언어 토글 및 INVERT 테마 지원, `viewer/dist/{app.js,atlas.wasm}` 재빌드
- **전 워크스페이스 구조 분해 및 `atlas-common` 분리 (`crates/`, `viewer/src/`, `desktop/src/`)**:
  - 공용 추출 인프라를 `crates/atlas-common`으로 분리해 비 Rust 5크레이트(`atlas-{cpp,go,py,ts,tcl}`)의 `atlas-extract`·`syn` 의존 제거
  - 대형 파일 53건 → **0건**, 고복잡도 함수(`CCN >= 15`) 279건 → **0건**, `god_function` 253건 → **0건** 달성 (`diff-data --expect refactor` 위반 0건, 고정 입력 바이트 동치 통과)

## v0.3.5 (2026-12-12)

`v0.3.4`(`4354b56`) 이후 `atlas-harness` 제품화(에이전트 프리셋·재개·리포트), 루프 핫 연산 스멜(`loop_hot_op`), Rust 작업 트리 증분 `update`, C++ 테스트 스레드 콜백 귀속 및 `-isystem` 헤더 수집 보강, GitHub Actions CI/릴리스 자동화 및 문서·스킬 정비를 묶은 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음(`v0.3.4` 데이터와 완전 호환)
- **증분 델타(`repo-atlas-delta/1`)**: 선택 필드 `tests`를 추가(additive-optional). `tests`가 없는 기존 델타도 그대로 읽히며, `tests`가 실린 델타는 `v0.3.5` 이상에서 테스트 델타 오버레이를 적용함
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지(바이너리 해시·`libclang` 버전 salt로 이전 바이너리 캐시와 자연 분리)
- **묶은 형식(`packed`)**: 판 **4 유지**
- **데스크톱 앱(`desktop/`)**: `desktop/Cargo.toml`·`desktop/tauri.conf.json` 버전을 워크스페이스와 같은 **`0.3.5`**로 동기화

### 주요 변경 사항

- **`atlas-harness` 제품화 (`crates/atlas-harness`)**:
  - `--agent claude|codex|agy` 프리셋 및 `--model` 추가: 각 에이전트 CLI 호출 방식과 임시 MCP 설정(`repo-atlas mcp` 자동 연결)을 일괄 구성해 `--agent-cmd` 수동 작성 부담을 제거
  - `Mode::Perf` 트리아지에 `SmellKind::LoopHotOp` 후보 합류 및 C/C++ 확장자 판별(`is_c_family`) 보완
  - `.atlas-harness/log.jsonl`에 `"run"` 실행 식별자 기록 및 `--resume` 중단 재개(완료 후보 건너뛰기), `atlas-harness report <path> [--run R]` Markdown 요약 리포트 커맨드 추가
- **엔진 루프 핫 연산 스멜 (`atlas-engine`, `atlas-cli`)**:
  - `SmellKind::LoopHotOp` (`loop_hot_op`) 신설: 루프 내부의 힙 할당·락·블로킹 I/O 패턴을 언어별(Rust / C·C++ / Python / JS·TS / Go / Tcl) 주석·문자열 제거 스캐너로 탐지(스키마·파싱 캐시 변경 없음, `atlas_smells` MCP 도구 및 `atlas-harness` perf 트리아지 연동)
- **C++ 테스트 스레드 콜백 정밀도 & Rust 작업 트리 증분 `update` (`atlas-cpp`, `atlas-engine`, `atlas-cli`)**:
  - C++ 테스트 패스(`indirect.rs`)에서 스레드 생성 사이트(`SiteKind::Spawn`)에도 콜백 전달자 귀속(`attribute_spawns`)을 적용하고, CMake 테스트 타깃의 `-isystem <repo-root>` 경유 저장소 내부 헤더를 `indirect.rs`가 수집하도록 수정 (`google/leveldb` `DBTest.MultiThreaded` → `DBImpl::Put`/`DBImpl::Write`/`LookupKey::LookupKey` 누락 해소, 프로덕션 그래프·`db_bench` 격리 유지)
  - `repo-atlas update`의 Rust 워크스페이스 지원 및 `repo-atlas build --no-ir` Rust 지원 추가 (`AtlasDelta.tests` 포함, 변경된 크레이트 기준 재추출)
- **GitHub Actions CI/릴리스 자동화 및 문서·스킬 정비 (`.github/workflows/`, `docs/`)**:
  - `.github/workflows/ci.yml`(Linux `scripts/check.sh` + notices + `eval_ab.test.py`, Windows 워크스페이스 테스트, macOS 릴리스 빌드, `desktop-linux`) 및 `.github/workflows/release.yml`(Linux `ubuntu-22.04` / Windows / macOS `macos-15` `repo-atlas`+`atlas-harness` 아카이브, `workflow_dispatch` dry-run 및 태그 자동 발행) 도입
  - `README.md`·`docs/OS-SUPPORT.md`·`docs/BUILD-GUIDE.md`(깨진 링크 9건 수정)·`docs/AGENT-PROMPT.md`·`docs/DATA-SCHEMA.md` 최신화 및 `docs/skill-draft/repo-atlas/SKILL.md` → `docs/skills/repo-atlas/SKILL.md` 정식 승격

## v0.3.4 (2026-12-12)

`v0.3.3`(`a753093`) 이후 C/C++ 멀티 타깃(CMake) 크로스-바이너리 컨텍스트 정밀도와 `atlas_tests_for`·`atlas_impact`·`eval_ab.py`의 컨텍스트 정합성을 고친 패치 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음(`Test.entryCtx`와 `Edge.ctx` 기존 필드만 활용, `v0.3.3`과 완전 호환)
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지(기존 파싱 캐시 그대로 재사용)
- **묶은 형식(`packed`)**: 판 **4 유지**

### 주요 변경 사항

- **C/C++ 테스트 타깃 `Test.entry_ctx` 및 라이브러리 FFI 실행파일 경계 (`atlas-cpp`)**:
  - CMake 테스트 실행파일(`leveldb_tests` 등)마다 링크 타깃 경계(`all_owners`, `makes = false`)를 계산해 `Test.entryCtx`를 기록함으로써, 테스트가 링크하지 않은 형제 실행파일(`db_bench` 등)의 가상 메서드 오버라이드에 잘못 도달하는 오탐을 제거 (`(denied, live)` 기준 dedup으로 다수 테스트 실행파일 환경의 상태 폭증 방지, `bin:` main 래핑 CTest는 기존 program 유지)
  - 라이브러리(인라인 공개 헤더 포함)에 정의된 FFI 진입점에서 직접 시작하는 탐색만 실행파일 전용 코드를 제외하고, 다른 실행파일·라이브러리 핸들러·테스트가 그 진입점을 통과할 때는 `open_pid`로 통과시켜 정상 호출 엣지가 잘리지 않도록 보완 (`context.rs` T1~T4 프로브 및 `binary_context` 통합 테스트 추가)
- **엔진 컨텍스트 인식 `tests_for`·`impact.commands` (`atlas-engine`)**:
  - `atlas_tests_for`가 `view.graph.nearest_states` + `query_nearest`로 `Edge.ctx`와 `Test.entry_ctx`를 따르도록 수정 (`google/leveldb` 실측 기준 `CountComparator::Name` 오탐 테스트 `100 → 0`, 코어 함수 `PackSequenceAndType` `117`·공유 헬퍼 `IsOK` `102` 회귀 0건)
  - `atlas_impact`의 `commands`가 `Graph::toward`(`direct_only: true` 포함)로 컨텍스트를 따르도록 수정 (`CountComparator::Name` 영향 커맨드 `21 → 1` `["bin:db_bench"]`)
- **A/B 벤치마크 스크립트 정합성 및 공정성 개선 (`scripts/eval_ab.py`, `scripts/eval_ab.test.py`)**:
  - `step_ctx` 단일 경로 기반 컨텍스트 인식 `Graph.tests_for`/`tested_functions`로 `atlas_tests_for`와 100% 패리티 확보
  - `callers`·`direct_callers`·`impact`·`hotspots` 프롬프트에 비테스트 타깃 범위 명시 및 ` (<target>)` 중복 표시명 접미사 매칭 보완, 단위 테스트 15건 추가

## v0.3.3 (2026-12-11)

`v0.3.2`(`5c0e454`) 이후 `atlas-harness` 실전 도그푸딩 결함 수정과 C/C++ Linux(`libstdc++`·`glibc`)·LLVM 18 호환성 패리티를 묶은 패치 릴리스.

### 호환성 및 마이그레이션 안내

- **스키마**: `repo-atlas/1` 유지. 추가·변경된 필드 없음(`v0.3.2`와 완전 호환)
- **파싱 캐시**: `repo-atlas-cpp-cache/20` 유지(바이너리 해시·`libclang` 버전 salt로 이전 바이너리 캐시와 자연 분리)
- **묶은 형식(`packed`)**: 판 **4 유지**

### 주요 변경 사항

- **`atlas-harness` 실전 도그푸딩 안정화**:
  - 바이너리 전용 저장소에서 Stage 0 검증이 `--lib` 없이 2단계 `cargo check`로 통과하도록 보완, `--bench-args`의 하이픈 인자 허용(`allow_hyphen_values`), `--test-cmd` 지원 및 Stage 1/3 테스트 중복 실행 제거
  - `triage`/`run`에 `--exclude-prefix`·`--target` 필터와 `self_pct > 0` 프로파일 후보 선정, Perf 프롬프트 벤치마크 안내 보강
  - C/C++ 기본 CMake 서브모듈 초기화, Stage 0 더티 서브모듈 가드 및 롤백 처리, CTest 실행 수 검증 보강
- **Rust 프로파일·IR Linux 호환 (`atlas-cli`, `atlas-extract`)**: `ingest-profile`의 `<Type>::fn::<T>` 단형화 심볼 정규화 및 Linux/크로스 파일시스템 환경에서 해시된 바이너리 `.ll` 파일 탐색 복구
- **C/C++ Linux (`libstdc++`) 및 LLVM 18 패리티 (`atlas-cpp`)**:
  - `libstdc++`의 상속된 `std::__shared_ptr::reset` 암시적 수신자 래퍼 해제(`poly.rs`), `std::unique_ptr<T>`/`std::shared_ptr<T>` 템플릿 수신자(`parse.rs::smart_param`)를 `indirect::std_class`로 판별
  - 배열 원소 순회 멤버 함수 포인터 호출(`kTransitions[]`)의 `"{t} 표"` 라벨 보존(`member_ptr.rs`), Linux 공유 PCH/일반 파싱 간 컴파일러 시스템 헤더 경로 별칭 정규화(사용자 `--include-root`/`-I`/`-isystem` 심볼릭 링크 제외, `cache.rs`), range-for 암시적 지역 변수(`__range1`/`__begin1`/`__end1`)의 `semHash` 지역 서수 부여(`refs.rs`), 비-Windows 호스트의 외부 Windows 경로 키 정규화(`paths.rs`)
  - LLVM 18(`libclang 18.1.3`) 호환: SFINAE `typename ` 접두어 처리(`sfinae.rs`), 종속 `MemberRefExpr` 필드 비교 및 `BinaryOperator` 스칼라 판정(`parse.rs`), 매크로 본문 확장 연산자 복원 및 타 파일 경계 검사(`indirect.rs`), `-ivfsoverlay` 활성 시 기본 C++ stdlib `--gcc-toolchain` 복구(`parse.rs`, `lib.rs`)
- **크로스OS 테스트 및 픽스처 정렬**: `stage1_e2e`(`python3` 탐색), `hof_and_api`(`pthread.h` 분기), `implicit_dtor`(Itanium/MSVC ABI), `unresolved_audit`(glibc/MSVC 변환 수), `stage3_refs_semhash`·`tables`(`detect_resource_dir`), `precise`(Windows `-G Ninja`), `cpp-history`·`cpp-cli`·`cpp-http`·`cpp-indirect` 정답 픽스처 갱신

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
