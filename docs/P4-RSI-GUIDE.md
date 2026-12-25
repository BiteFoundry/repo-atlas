# Git 없는 C/C++ RSI 운영 가이드

`atlas-harness`는 기준본(S0)을 별도 디렉터리에 고정하고 후보마다 소스, 생성물, 빌드와 측정을 분리한다. 통과한 후보는 스냅샷 s1, s2 등으로 누적한다. 보고서의 `commit`은 스냅샷 승격을 뜻한다. 검토할 결과물은 `accepted.patch`와 `changes.json`이다. 원본 client에 패치를 적용하거나 P4 changelist를 만들지 않는다.

## 1. 기준본과 도구 선택

npm 패키지에는 이 가이드가 동봉된다. 아래 `examples/` 링크와 저장소 루트 기준 명령은 같은 버전의 [소스 저장소](https://github.com/bitefoundry/repo-atlas/tree/main/examples)에서 사용한다.

- **P4 없이 시작**하려면 [실행 예제](../examples/p4-cpp-rsi/README.md)의 명령을 순서대로 따른다. [완전한 설정](../examples/p4-cpp-rsi/atlas-rsi.toml)은 `version = 2`, `baseline = "prepared"`, `prepared_dir = "."`를 쓴다. 그 디렉터리 전체가 입력이다. 빌드 캐시, 인증 파일, VCS 메타데이터와 비공개 평가 자료를 제외한 소스 사본을 준비한다. 명령을 실행한 디렉터리가 상대 설정 경로의 기준이다.
- **Perforce**에서는 읽기 가능한 Helix Core `p4` 2025.2 이상, 유효한 로그인과 client가 필요하다. `p4d`는 로컬 통합 시험에만 쓴다. 예제에서 `baseline = "have"`로 바꾸고 `prepared_dir`을 제거한다. `source_subdir`, 분석할 실제 경로, CDB와 외부 입력을 해당 client에 맞춘다. `state_root`와 결과 경로를 client 밖에 둔다.
- **공통**으로 같은 빌드의 `atlas-harness`와 `repo-atlas`, libclang, 프로젝트 컴파일러와 실행 가능한 래퍼를 준비한다. 저장소에서 `cargo build --locked -p atlas-harness -p atlas-cli`로 빌드할 수 있다. `repo-atlas`는 PATH 또는 `--control-bin`으로 지정한다. npm으로 설치한 래퍼를 지정해도 된다(§2.3). Git과 CMake는 v2 내부 인덱싱에 필요 없다. 사용자가 지정한 빌드도 이를 호출하지 않아야 완전히 독립적으로 동작한다.
- Linux/WSL2에서는 사용자 네임스페이스와 `bwrap`이 필요하다. Windows 네이티브나 네트워크를 쓰는 원격 에이전트는 현장 격리 래퍼를 준비한다. 측정에는 아래 지표 JSON을 지원하는 `hyperfine` 또는 사용자 측정기가 필요하다. `perf` 등은 명령어 수나 프로파일을 수집하는 래퍼에서 사용한다. 카운터 접근 권한을 해당 격리 환경에서 확인한다. 예제는 g++, POSIX sh, Python 3의 경과 시간 측정기를 쓴다.

### P4 실행 순서

아래는 client 루트가 `/work/dev`, 분석 대상이 `product`, 설정의 `state_root`가 `/scratch/rsi`인 경우다. 상위 `.p4config` 사용 시 `P4CONFIG=.p4config`를 설정한다. `--agent-cmd`의 실행 파일은 샌드박스에서도 보이도록 설치한다.

```sh
atlas-harness plan /work/dev/product --config atlas-rsi.toml --format json
atlas-harness plan /work/dev/product --config atlas-rsi.toml --vcs p4 --full --check-execution --format json
atlas-harness run /work/dev/product --config atlas-rsi.toml --vcs p4 \
  --corpus /data/corpus --control-bin /usr/local/bin/repo-atlas \
  --agent-cmd '/usr/local/bin/local-agent'
atlas-harness report /scratch/rsi --format md
atlas-harness report /scratch/rsi --format json
```

먼저 `activeRoot`, `view`와 `analysisRoot`를 점검한다. `buildRoot`는 후보에서 펼쳐질 작업 디렉터리 템플릿이다. `editable`, `readonly`, `externalInputs`와 `writeScope`를 확인한다. 빠른 P4 계획에서 최상위 `p4Verified=true`는 client와 매핑 확인을 나타낸다. `unopenedChanges.status=unknown`이고 `baseline.p4Verified=false`다. `--full`에서 `checked`, `baseline.reconcileHash`와 검증한 have 정보를 확인한다. 복원 바이트를 읽지 않은 계획에서는 snapshot ID가 비어 있을 수 있다. prepared는 두 검증 플래그가 모두 false다.

### v0.5.4 실행 전 점검

`--check-execution`은 `readiness`와 `budgetScope`를 추가한다. 매핑이나 링크 검사에 실패해도 샌드박스 사전 검사와 고정 실행 파일 확인을 계속한다. `cpp.cdb_cmd`가 있으면 그 명령을 우선하고, 빈 명령은 `cdb_cmd_empty`로 실패한다. 명령이 없으면 정적 CDB와 응답 파일의 경로 치환을 메모리에서 검사한다. 기본 측정기는 `hyperfine`이다. 사용자의 빌드·테스트·에이전트는 실행하지 않는다. 계획 실패나 `fail` 항목이 있으면 종료 코드는 1이다. 실행 시 결정되는 경로, 에이전트, 스냅샷 호환성 등은 `not_checked`로 표시한다.

v0.6.0부터 설정한 `cpp.gen_cmd`(`generate`), `execution.extra_check`(`extraCheck`), `profile.cpu_cmd`·`mem_cmd`(`profile`)도 점검한다. Linux bwrap에서는 명령마다 실제 단계와 같은 마운트에서 실행 파일, 심볼릭 링크 대상, `#!` 인터프리터(`env`가 찾는 명령 포함)를 확인한다. `{workspace}`는 원본이 아닌 사본 위치로 해석하므로 원본 절대 경로를 쓰는 명령은 여기서 실패한다. 경로는 `readiness.<항목>.evidence.path`와 `diagnostics[].details.path`에만 들어가고 `--redact`가 치환한다.

| 코드 | 조치 |
|---|---|
| `sandbox_executable_not_found` | 샌드박스 `PATH`에 없다. 마운트되는 디렉터리에 설치하거나 단계별 `ro_paths`에 더한다. |
| `sandbox_executable_unreachable` | 링크 대상이나 경로가 샌드박스 안에 없다. 대상의 상위 디렉터리를 단계별 `ro_paths`에 더한다. |
| `sandbox_executable_not_executable` | 실행 권한이 없거나 일반 파일이 아니다. |
| `sandbox_interpreter_unreachable` | `#!` 인터프리터가 샌드박스 안에 없다. |
| `cwd_missing` | 고정 `cwd`가 슬롯에 복사될 파일·디렉터리 집합에 없다. `source_subdir` 안으로 옮기거나 `external_inputs`에 선언한다. |

C/C++ 실행과 재개 시 고정한 제어 바이너리의 `update --help`로 호환성을 확인한다. 0.5.4 이상에서는 `compileConfig.units`가 있는 기준 atlas를 사용한다. 구버전 atlas라면 `repo-atlas migrate`로 채우거나, 0.5.4 이상으로 다시 만들거나, `--atlas`를 생략한다. v2에서는 `--atlas-report`를 함께 주면 그대로 쓸 수 있다(§2.3). `--atlas`나 `cpp.index_cmd`를 쓰면 제어 바이너리는 0.5.7 이상이어야 한다. 0.5.3 이하 도구와 구버전 atlas 조합도 쓸 수 있다. 매 라운드 전체 CDB를 제공한다. 0.5.4부터 승격 시 검증된 보고서에서 번역 단위별 컴파일 구성 수를 갱신한다. 다음 라운드에서 디스크에 남은 파일이나 컴파일 구성이 CDB에서 누락되면 거부된다.

### VCS 결정과 우선순위

| 설정 | `--vcs` | 발견 상태 | 결과 |
|---|---|---|---|
| 설정 없음 또는 v1 | 생략·auto·git | Git | 기존 worktree 모드. 설정이 없으면 `--mode` 지정 |
| 설정 없음 또는 v1 | p4 | 모두 | v2 설정 필요 오류 |
| v2 | git | 모두 | v1을 사용하라는 오류 |
| v2, kind=git 또는 baseline=submitted | 모두 | 모두 | 지원 범위 오류 |
| v2, prepared | auto·p4 | 모두 | prepared_dir에서 시작. P4와 Git 호출 없음 |
| v2, have | auto | P4만 | P4 실행 |
| v2, have | auto | Git과 P4 | 모호함 오류. P4를 선택하려면 `--vcs p4` |
| v2, have | p4 | P4 있음 | 상위 .git 유무와 무관하게 P4 실행 |
| v2, have | auto·p4 | P4 없음·연결 실패 | 중단. Git 자동 전환 없음 |

`plan`은 `--config`로 v2 파일을 지정한다. `--format text|json`을 지원한다. S0까지만 실행하는 플래그(§4)가 없으면 `run`은 `--agent claude|codex|agy`와 `--agent-cmd` 중 하나를 받는다. `--model`은 프리셋 전용이다. 사용자 에이전트는 소스 루트에서 프롬프트를 표준 입력으로 받는다. Unix는 `sh -c`, Windows는 `cmd /S /C`로 실행한다.

명시한 `--beam-width`, `--scope`, `--limit`, `--max-attempts`가 각각 rsi의 beam_width, scope, candidates_per_round, max_attempts를 덮어쓴다. `--readonly-prefix`는 금지 목록에 추가한다. `--exclude-prefix`는 후보에서 제외하며 `--target`은 함수 ID 하나를 지정한다. `--metrics`는 프로파일 sidecar, `--atlas`는 S0와 snapshot.id가 일치하는 atlas JSON이며 S0 재색인을 생략한다. `--atlas-report`는 그 atlas를 만든 빌드 보고서다. `--atlas-mode`와 `--atlas-strip-prefix`는 S0와 다른 atlas의 쓰임을 정한다(§2.3). `--seed`, `--seed-direction`, `--seed-depth`, `--include-prefix`는 rsi의 같은 이름 필드를 덮어쓴다. `--workload <NAME>`은 그 train 워크로드만 쓰며 여러 번 줄 수 있다. holdout은 항상 검사한다. `--corpus` 생략 시 빈 전용 디렉터리를 쓴다.

v2에서 `--mode`, `--bench-bin`, `--bench-args`, `--bench-cmd`, `--gbench`, `--min-speedup-pct`, `--max-rss-pct`, `--build-cmd`, `--build-dir`, `--compile-commands`, `--target-dir`, `--test-cmd`, `--extra-check`, `--atlas-cmd`를 명시하면 충돌한다. 해당 항목은 TOML에 둔다.

### 명령별 부작용

| 명령 | 읽기와 실행 | 쓰기 |
|---|---|---|
| `plan` | 설정, 경로, P4 info/client/where/opened/changes 또는 prepared 트리 | stdout과 오류 진단만. state, 캐시 생성 없음 |
| `plan --full` | 추가로 have/files/fstat/where, reconcile 미리보기, 파일 검사. 복원용 print와 빌드 생략 | 빠른 계획과 동일 |
| `plan --check-execution` | 도구·샌드박스와 CDB 점검 | 기본 계획과 동일 |
| `plan --atlas <PATH> --cost-profile <PATH>` | atlas와 `build --cost-profile-out` 파일로 비용 추정을 보탠다 | 기본 계획과 동일 |
| `plan --external-links-out <PATH>` | 링크 검사 완료 시 위반 내역 수집 | 지정 JSONL 파일 교체 |
| `prepare` | 설정, 소스 트리, 링크 대상, CDB, P4 have 상태와 필요 시 print | `--out`, manifest, `--config-out`. `--dry-run`은 stdout만 |
| `run --vcs p4` + have | 위 검사와 필요 시 print, 사후 재검사, 격리 실행 | state_root, 지정 export와 `--memory` 파일, 선택 `--progress-jsonl` 파일(§4). 원본과 서버에 변경 명령 없음 |
| `run` + prepared | 로컬 파일과 선택 manifest 검사, 격리 실행 | 같은 전용 경로와 선택 `--progress-jsonl` 파일. P4 호출 없음 |
| `report` | state_root, report.json, log.jsonl 또는 기존 Git 저장소 조회 | stdout만 |
| `status` | 실행이 남긴 파일 조회(v0.9.0, §4) | stdout만 |

P4 어댑터의 읽기 명령은 `info`, `client -o`, `where`, `have`, `files`, `fstat`, `opened`, `changes -s shelved`, `reconcile -n`, `print`다. 일반 응답은 `-ztag -Mj`, 복원은 `-ztag -G -x - print`를 사용한다.

### 부분 매핑 View 점검 (v0.5.2)

`baseline = "have"`에서 분석 루트 전체를 한 번에 매핑할 필요는 없다. 예를 들어 `product` 아래의 서로 다른 depot 경로를 다음처럼 연결할 수 있다. 여기서 `dev`는 client 이름이다.

```text
//lib/a/...         //dev/product/modA/...
//lib/b/...         //dev/product/modB/...
//api/public.h      //dev/product/single.h
-//lib/a/gen/...    //dev/product/modA/gen/...
//api/keep.h        //dev/product/modA/gen/keep.h
```

빠른 `plan --format json`에서 최상위 `mapping`을 먼저 본다. `rules`는 서버 순서대로 `order`, `kind`, `localRel`, `recursive`, `depot`, `active`를 기록한다. 뒤의 제외·재포함·재매핑까지 적용한 뒤 유효한 포함 규칙에서 중복 범위를 덜어낸 목록이 `queryScopes`다. 미매핑 부모로 합치지 않는다. `--full`에서는 `baseline.mapping`과 파일별 `depotFile`, `haveRev`도 대조한다.

| 사례 | 확인할 결과 |
|---|---|
| S1 · 루트 직접 매핑 | 루트 전체가 매핑되면 `status="mapped"`, `directRootMapped=true`다. |
| S2 · 위 View의 첫 두 줄 | 부모에서 `mapped`이고 `directRootMapped=false`다. `queryScopes`는 두 모듈이다. `--full`에서 하위 모듈을 개별 조회한 결과와 같은 파일·리비전을 얻는다. |
| S3 · 다섯 줄 모두 | `single.h`와 재포함한 `modA/gen/keep.h`가 남는다. `reconcile -n`은 제외 트리를 재귀 조회하지 않고 재포함 파일을 직접 조회한다. 제외 파일과 미매핑 `local_only/`의 링크는 검사·수정 대상에서 빠진다. |
| S4 · 오류 구분 | 아래 표의 코드로 연결, 권한, 미지원 규칙, 매핑 없음, 동기화 파일 없음을 구분한다. |
| S5 · 모듈별 리비전과 로컬 변경 | 수집 전후에 같은 매핑으로 have·opened와 분할한 reconcile 범위를 검사한다. 열린 파일과 `restore-have` 복원 파일은 정확한 파일명으로 보호한다. `math.c` 보호가 `math.cpp`까지 막지 않는다. |
| S6 · 복수 링크 위반 | 유효 범위에서 발견한 링크 위반을 §2.1에 따라 모아서 보고한다. 미오픈 add가 함께 있어도 링크 진단이 먼저 나온다. |
| S7 · 부분 매핑에서 실행 | `run`도 같은 매핑 규칙을 쓴다. 매핑된 파일 중 `editable`과 보호 규칙이 허용한 파일만 변경할 수 있다. 여러 라운드의 승격을 합친 패치를 S0 사본에서 검증한다(§4). |

### 실패 JSON과 지원 문의 (v0.5.3)

`plan --format json`은 실패해도 stdout에 JSON 한 건을 쓰고 **비0으로 종료**한다. `diagnostics[]`의 `field`, `code`, `reason`, `fix`와 제공되는 `details`를 확인한다. 매핑 판정 뒤에 실패했다면 확정한 `mapping`을 보존한다. `mapped`만으로 실행 가능 여부를 판단하지 않는다.

| 코드 | 판단과 조치 |
|---|---|
| `p4_unmapped` | `unmapped`. 유효한 매핑이 없다. client와 분석 경로를 확인한다. |
| `p4_connection` | 판정 중이면 `indeterminate`. 서버 주소와 연결을 확인한다. |
| `p4_permission` | 판정 중이면 `indeterminate`. 로그인과 조회 권한을 확인한다. |
| `p4_unsupported_view` | `indeterminate`. `&` ditto, `*` 패턴, 같은 로컬 경로에 다른 depot 파일이 겹치는 모호한 `+` overlay 등을 확인한다. |
| `p4_no_have_files` | `--full`에서 매핑은 `mapped`인데 have가 0건이다. `field="vcs.have"`이며 해당 client의 동기화 상태를 확인한다. |
| `p4_local_path_unresolved` | P4 레코드의 로컬 경로를 하나로 확정할 수 없다. `details`에서 `stage`, `command`, 조회 범위(`queryScope`)와 범위 수(`scopeCount`)를 확인한다. `mappingResolved=true`이면 `recordIndex`, `recordKind`, `presentFields`로 찾은 레코드를 보존된 `mapping`과 대조한다. |
| `baseline_inspection_failed` | 설정을 읽은 뒤 작업공간이나 prepared 기준본 검사에 실패했다. `details.stage`에서 실패한 단계를 확인하고 `details.mappingResolved=true`이면 보존된 `mapping`을 점검한다. |
| `external_link` | 링크 위반이나 검사 상한을 확인하고 입력을 재구성한다(§2.1). |
| `vcs_ambiguous` | auto에서 Git과 P4가 함께 발견됐다. P4가 맞으면 `--vcs p4`로 지정한다. |
| `config_invalid` | 설정 파일 경로·버전·TOML과 지적된 필드를 점검한다. |

`p4_*` 진단의 `details`에는 실패 단계(`stage`), 명령(`command`), 매핑 확정 여부(`mappingResolved`)가 들어간다. P4 명령 오류에는 `severity`와 `generic`도 기록한다.

`p4 -ztag -Mj`의 `OutputInfo` 안내 메시지(`level` + `data`)는 걸러내고 권한·연결·인증·매핑 오류는 보고한다. `recordIndex`는 안내 메시지를 거른 뒤 남은 레코드에서 0부터 센다. `verify_where` 단계에서는 원래 `have` 응답의 순번이다.

외부 지원 문의에는 다음처럼 `--redact`로 계획과 링크 내보내기 결과를 치환한다. 빠른 진단에는 `--full`을 생략한다.

```sh
atlas-harness plan /work/dev/product --config atlas-rsi.toml --vcs p4 \
  --full --format json --redact > plan.json 2> plan.err
```

`redacted=true`를 확인한다. 성공·실패 모두 stdout과 stderr에 원래 서버·사용자·client 이름, 절대경로, depot명, 파일명, 동적 workload 이름을 노출하지 않는다. 예를 들어 `<CLIENT_ROOT>`, `<STATE_ROOT>`와 외부 루트별 토큰을 쓰고, `output.directory`가 `state_root` 안이면 같은 `<STATE_ROOT>` 아래에 둔다. 밖이면 `<OUTPUT_DIR>`로 구분한다. View 양쪽 경로, 두 위치의 mapping, 링크 맵의 키와 값, 명령 인자와 `workloads.wl1.comparator` 같은 진단 필드도 일관되게 치환한다.

`presentFields`의 비표준 태그와 비표준 `fileType`은 각각 `field1`, `type1` 같은 토큰으로 치환한다. 포함·상대 관계, placeholder, 해시, 리비전과 표준 파일 타입은 남으므로 공유 전에 내용을 검토한다. 치환은 표시용 사본에만 적용한다. 실행 상태, 패치, 원본 TOML과 별도로 만든 로그에는 적용되지 않는다.

## 2. v2 TOML 필드

최상위 `version = 2`를 지정한다. 알 수 없는 키는 오류다. 목록은 별도 표시가 없으면 빈 배열이다. `CmdSpec`은 `["program", "arg"]` 또는 `{ argv = ["program", "arg"], cwd = "{workspace}" }`이다. argv 항목을 개별 인자로 넘긴다. 셸이 필요한 명령은 셸을 명시한다. 상대 cwd는 후보 workspace 기준이다.

| 테이블 | 필드와 기본값 | 의미 |
|---|---|---|
| vcs | `kind="p4"`, `baseline="have"` | have 또는 prepared |
| vcs | `unopened_changes="reject"` | reject 또는 restore-have |
| vcs | `prepared_dir`, `prepared_manifest` | prepared는 디렉터리 필수, 전수 해시 목록 선택 |
| workspace | `state_root` 필수, `source_subdir="."` | 원본 밖 실행 상태, 원본 루트 기준 분석 디렉터리 |
| workspace | `editable` 필수, `readonly` | 분석 루트 기준 접두사 배열. 금지 규칙 우선 |
| workspace | `external_inputs`, `static_generated_inputs` | workspace 루트 기준 실제 경로. 고정 의존성과 미리 생성한 입력을 복사·해시하고 읽기 전용으로 유지 |
| workspace | `new_files="reject"` | 에이전트가 만든 새 파일을 거부한다. discard는 지우고 계속한다(§3) |
| cpp | `compile_commands`, `cdb_cmd` | 하나 이상 필수. 둘 다 있으면 후보별 cdb_cmd 산출물 사용 |
| cpp | `gen_cmd` | CDB보다 먼저 실행하는 헤더 생성 CmdSpec |
| cpp | `path_map`, `include_roots` | `"/work/dev={workspace}"`, `"support={workspace}/shared/support"` 같은 매핑 문자열 배열 |
| cpp | `symlinks="resolve"`, `no_ir=false` | resolve 또는 keep, IR 분석 생략 여부 |
| cpp | `allowed_external_prefixes` | SDK 경로 배열. 원본 경로 예외나 샌드박스 마운트 권한을 주지 않는다 |
| cpp | `jobs`, `cache_dir`, `fast_pch=false`, `pch_warm=false`, `cache_errors=false`, `max_rss` | 색인 자원과 캐시(§2.3) |
| cpp | `base_report`, `index_cmd`, `allow_full_reindex=true` | S0 보고서, 외부 S0 색인 CmdSpec, 라운드 중 전체 재색인 허용(§2.3) |
| cpp | `atlas_mode="strict"`, `atlas_strip_prefix` | S0와 다른 `--atlas`의 쓰임과 그 경로에서 뗄 접두사(§2.3) |
| execution | `cwd="{workspace}"`, `env={}` | 기본 작업 경로와 문자열 환경변수 맵. P4로 시작하는 키 금지 |
| execution | `sandbox="bwrap"`, `sandbox_cmd`, `ro_paths` | bwrap 또는 custom. custom은 격리 CmdSpec 필수. ro_paths는 bwrap의 추가 절대 경로 |
| execution.stage.<name> | `network=false`, `ro_paths` | bwrap의 단계별 네트워크와 추가 읽기 전용 경로(§2.4) |
| execution | `build`, `release_bin`, `compiler_cache_dir` | 필수 CmdSpec과 새 실행 파일 경로. `compiler_cache_dir`(v0.10.0)는 `Stage::Build`에만 rw 마운트하고 `ccache` 환경변수(`CCACHE_DIR`, `CCACHE_BASEDIR`, `CCACHE_NOHASHDIR`)를 기본 주입해 후보 슬롯·라운드 간 증분 빌드를 가속(`final_verify`는 무캐시 빌드) |
| execution | `test`, `test_format`, `extra_check`, `fast_test` | 필수 테스트 CmdSpec과 json/junit/ctest/exit-code. 선택 `extra_check`는 전체 테스트 앞에, `fast_test`(v0.10.0)는 벤치마크 앞에 실행해 깨진 후보를 조기 기각(`{selected_tests_file}`, `{selected_tests_regex}` 지원) |
| execution | `benchmark`, `command_timeout_seconds=600` | 측정 CmdSpec 생략 시 hyperfine. 명령별 제한 시간 |
| rsi | `objective="runtime"`, `scope="micro"` | runtime/memory/pareto, micro/macro/hybrid |
| rsi | `beam_width=1`, `build_concurrency`, `max_rounds=2`, `candidates_per_round=2`, `max_attempts=1`, `max_wall_seconds=3600` | 병렬 폭, 동시 빌드 상한(v0.10.0, 생략 시 배치 크기), 라운드, 후보 수, 시도 수, 누적 시간 예산 |
| rsi | `carry_over_on_error=false`, `reprofile_on_promote=false` | 빌드·`fast_test`·`tests` 오류 시 직전 편집+오류 tail을 새 클린 슬롯으로 이어감(`max_attempts >= 2`와 함께 사용), 승격 직후 다음 라운드에서 즉시 재프로파일(v0.10.0) |
| rsi | `seed`, `seed_direction`, `seed_depth`, `include_prefix` | 후보 범위: 시드 배열, callees/callers/both, 홉 수, 파일 접두사 배열(§2.5) |
| rsi | `coverage` | `repo-atlas ingest-coverage`가 만든 커버리지 사이드카. 설정 파일 기준 경로(v0.9.0, §2.6) |
| profile | `cpu_cmd`, `mem_cmd`, `strip_prefix` | 채널별 CmdSpec 배열과 프로파일 경로에서 제거할 접두사 배열 |
| profile | `root`, `roots` | 집계할 하위 트리의 함수나 커맨드, 또는 그 배열. `ingest-profile --root`로 전달(§2.5) |
| gate | `time_metric="instructions"`, `ab_pairs=8`, `final_verify=false` | instructions/wall, A/B 쌍 수, 마지막 S0 대 Sn 재검증 |
| gate | `min_speedup_pct=3.0`, `min_rss_reduction_pct=3.0` | 목적별 최소 개선율(%) |
| gate | `max_speed_regression_pct=2.0`, `max_rss_regression_pct=2.0` | 허용하는 최악의 회귀율(%) |
| gate.complexity | `max_changed_loc`, `max_macro_changed_loc`, `max_fn_lines`, `max_fn_cyclomatic`, `max_fn_nesting` | 선택 정수 한도. 변경 줄, macro 변경 줄, 함수 줄, 순환 복잡도, 중첩 |
| [[workloads]] | `name`, `cmd`, `oracle` 필수, `cwd` 선택, `holdout=false` | 고유한 단일 파일명, 직접 실행할 명령 문자열, 출력 비교 방식과 역할 |
| [[workloads]] | `weight=1.0`, `objective` | 후보 점수의 가중치와 이 워크로드만의 목적. 생략하면 `rsi.objective` |
| [[workloads]] | `comparator`, `comparator_version`, `comparator_version_cmd` | custom 비교기와 버전 문자열 또는 버전 CmdSpec |
| output | `directory` 필수 | 예를 들어 `"{state}/export"`. runs 하위 금지 |

### 2.1 외부 입력과 링크 진단

| 설정 | 기준 경로 | 절대경로 | 적용 단계 | 동작과 제약 |
|---|---|---|---|---|
| `workspace.external_inputs` | 작업공간 루트(`active_root` 또는 `prepared_dir`) 기준 상대경로 | 불가 | S0 수집 · Stage 0 변경 검사 · 샌드박스 | 선택한 실체를 복사하고 SHA-256을 기록한다. 쓰기 비트를 제거하고(`chmod a-w`) bwrap에서 읽기 전용으로 마운트한다. 후보가 수정할 수 없다. |
| `execution.ro_paths` | 호스트 | 필수 | Linux bwrap **전 단계(에이전트 포함)** | 최소 루트에 `--ro-bind`를 추가한다. 원본 client, `$HOME`, `P4TICKETS`, `private/`와 겹치면 거부한다. **에이전트에 숨길 빌드 전용 참조 루트에는 사용하지 않고** 단계별 `execution.stage.<name>.ro_paths`에 둔다(§2.4). |
| `cpp.allowed_external_prefixes` | 호스트 경로 | 권장, 현재 형식 강제 검증 없음 | v2 스키마 선언 | 현재 `cdb_remap`은 재매핑 후 남은 원본 client 경로를 거부하고 그 밖의 경로는 이 목록으로 제한하지 않는다. 이 필드로 마운트 권한이나 원본 경로 예외를 부여할 수 없다. |

`state_root`와 출력은 원본 client 또는 prepared_dir와 같거나 상하위 관계이면 안 된다. `source_subdir="product"`일 때 `editable=["core/"]`는 `product/core`를 가리킨다. `product/support -> ../shared/support` 같은 상대 링크는 실제 대상을 `external_inputs=["shared/support"]`에 선언한다. 링크 교체, 경로 이탈, 파일 추가·삭제와 실행 비트 변경은 허용하지 않는다.

have는 파일별 `#have`를 사용한다. 열린 파일은 default와 numbered changelist 모두 수정 대상에서 빼고 해당 리비전을 복원한다. shelf는 `shelvesDetected`에 번호만 기록한다. 미오픈 edit/delete/move-delete와 수정 영역의 add는 기본적으로 중단한다. `restore-have`는 추적 파일을 복원하고 로컬 추가 파일은 제외한다. 수집 후 View, have, opened, reconcile과 복사한 파일 해시를 다시 확인한다. 원본이 변했으면 안정된 상태에서 새 실행을 시작한다.

prepared_manifest는 `.git`(디렉터리·worktree 파일·심볼릭 링크, 모든 깊이)을 제외한 모든 일반 파일의 workspace 상대 경로와 SHA-256을 대조한다(`baseline = "prepared"`와 `prepare`는 `.git` 엔트리를 자동으로 건너뛰며, `v0.11.0` 이전 매니페스트의 `.git` 행도 호환을 위해 무시한다). 다음 구조 또는 `{"product/core/a.cc":"<sha256>"}` 형식의 맵을 사용한다. 해시는 실제 64자리 소문자 16진수로 채운다. `symlinks`를 제공하면 전체 링크 맵도 일치해야 한다. manifest 자체는 입력 트리 밖에 둔다.

```json
{"files":[{"workspaceRel":"product/core/a.cc","sha256":"<sha256>"}],"symlinks":{}}
```

#### 링크 위반을 읽는 법 (v0.5.2)

`plan --full --format json`에서 `code="external_link"`인 진단의 `details`를 확인한다. 아래는 검사 대상과 결과를 읽는 순서다.

| 필드 | 의미 |
|---|---|
| `items[].logicalPath`, `linkTarget` | 발견한 링크 경로와 링크에 기록된 대상 |
| `items[].intermediateLinks`, `finalTarget` | 중간에 거친 링크와 추적한 최종 대상. 디렉터리 링크 다음의 `..`는 그 링크를 펼친 뒤 해석한다. |
| `items[].reason` | 예를 들어 `absolute_target`, `escapes_workspace`, `intermediate_symlink_escapes_workspace`, `outside_external_inputs`, `editable_symlink`, `external_input_root_is_symlink`, `broken_target`, `permission_denied`, `symlink_loop`, `hop_limit_exceeded`(40홉 초과) |
| `totalFound`, `shown`, `omittedDetails`, `truncated` | 발견한 위반 중 최대 50건만 표시한다. 생략 수는 `totalFound - shown`이다. 생략이 있으면 `truncated=true`이고 검사는 계속한다. |
| `scanTruncated` | 링크 검사 상한 50,000건에 도달해 검사를 완료하지 못했다. 이 경우에도 기준본을 거부한다. |

표시 한도 50건을 넘는 위반까지 수집하려면 `--external-links-out /scratch/links.jsonl`을 추가한다. have 모드에서는 `--full`이 필수다(생략 시 종료 코드 2). 각 행의 `targetGroup`은 대상의 상위 경로다. `exportedCount`와 `exportedPath`는 `external_link` 진단에 표시된다. `scanTruncated=true`면 검사한 범위만 내보내고 실패한다. 검사 완료 후 위반이 0건이면 후속 진단이 있어도 빈 파일을 쓴다. 검사 전 연결·매핑 실패 시 파일을 만들지 않는다. 출력은 client·prepared 트리 밖에 두고 설정, CDB, prepared manifest와 다른 경로를 지정한다.

`--full`은 복원용 `p4 print`를 실행하지 않는다. 따라서 복원할 링크 중 검사하지 못한 경로는 `baseline.uncheckedRestoredSymlinks`에 남기고 실제 수집 시 복원 내용을 검사한다. 선언한 입력의 루트·조상·내부 링크도 확인한다.

client 밖을 가리키는 링크가 많으면 `atlas-harness prepare`(v0.6.0)로 사본을 만든다. 먼저 `--dry-run`으로 분류와 차단 사유를 본다.

```sh
atlas-harness prepare /work/dev/product --config atlas-rsi.toml --out /scratch/prepared --dry-run
atlas-harness prepare /work/dev/product --config atlas-rsi.toml --out /scratch/prepared --config-out prepared.toml
atlas-harness plan /work/dev/product --config prepared.toml --full --check-execution
```

- 원본은 읽기만 한다. 링크가 닿는 외부 파일과 디렉터리는 `external_inputs` 아래에 쓰기 비트를 뺀 사본으로 두고, 링크는 그 사본을 직접 가리킨다. 깨진 링크는 빼고 `skippedBrokenLinks`에 적는다.
- `--config-out`은 사본, manifest(기본 `<out>.manifest.json`), 경로를 바꾼 정적 CDB를 쓰는 설정을 만든다. `--compile-commands`는 설정의 CDB를 대신하고, `--report <빌드 보고서>`는 링크 없이 include한 외부 비시스템 헤더도 복사한다.
- `--allow-external-root <DIR>`(반복 가능)을 주면 그 아래의 외부 파일만 허용한다. `--vcs`는 auto, p4, prepared 중 하나, `--format`은 text나 json이다.
- 수정 영역 안의 링크, 수정 영역을 가리키는 내부 링크, 인증 파일, 읽을 수 없는 파일이 있으면 아무것도 쓰지 않고 실패한다. `--dry-run`은 이를 `errors`에 모두 적고 종료 코드 1을 낸다. 이미 있는 출력은 덮어쓰지 않는다.

필요한 파일만 직접 고르려면 [선별 복사 예제](../examples/p4-cpp-rsi-prepared-links/README.md)처럼 일반 파일을 `prepared/external_shared/`에 복사한다. 소스 쪽 링크가 중간 링크 없이 복사본을 직접 가리키게 만들고 `external_inputs = ["external_shared"]`로 선언한다. CDB도 복사본을 사용해야 한다.

### 2.2 외부 배치 빌드 실행기와 격리 경계

`execution.env`는 대소문자와 무관하게 `P4*` 키를 거부한다. 원본 P4 인증 자료와 서버·client 정보가 후보나 에이전트로 넘어가는 것을 막기 위해서다. 원본 조회는 harness에 맡긴다. bwrap은 로컬 자식의 네트워크를 분리하며 원격 컴파일 노드의 파일시스템이나 접근 정책은 관리하지 않는다.

빌드에만 로컬 참조 루트나 네트워크가 필요하면 bwrap의 `[execution.stage.build]`를 쓴다(§2.4). 원격 노드까지 통제해야 하면 `sandbox = "custom"`으로 단계별 접근을 강제한다. 다음은 현장 래퍼용 인터페이스 예시다. 실제 경로로 바꾸고 §3의 테스트 설정도 추가한다.

```toml
[cpp]
gen_cmd = ["/opt/site/gen", "{workspace}", "{gen_dir}"]
cdb_cmd = ["/opt/site/cdb", "{workspace}", "{gen_dir}", "{cdb_out}"]

[execution]
sandbox = "custom"
sandbox_cmd = ["/opt/site/isolate", "--stage", "{stage}", "--src", "{workspace}", "--gen", "{gen_dir}", "--build", "{build_dir}", "--tmp", "{tmp}", "--"]
build = ["/opt/site/build-sync", "{workspace}", "{gen_dir}", "{cdb}/compile_commands.json", "{build_dir}"]
release_bin = "{build_dir}/app"
command_timeout_seconds = 1800
```

1. **단계 구분**. `sandbox_cmd`는 첫 실행 파일 뒤에서 위 네 경로와 `{stage}`를 치환하고 실제 명령 argv를 덧붙인다. `{stage}`는 `preflight`, `agent`, `generate`, `cdb`, `index`, `build`, `test`, `measure`, `profile`, `compare` 중 하나다. 같은 값이 환경변수 `ATLAS_SANDBOX_STAGE`에도 들어가며 `execution.env`로 바꿀 수 없다. 신뢰하는 래퍼가 단계와 진입점, 인자, 후보 경로를 확인한 뒤 권한을 정한다. 에이전트에는 허용한 소스 사본과 임시 공간만 열고 빌드 전용 경로·인증 자료·원격 연결을 차단한다. 빌드 권한은 승인한 빌드 진입점에만 준다.
2. **입력과 출력**. 생성부터 동결된 `{workspace}`를 읽기 전용으로 제공한다. 생성기는 `{gen_dir}`에만 헤더를 만들고 CDB 래퍼는 `{cdb_out}`에 원시 DB를 쓴다. 중첩 `@rsp`도 변환 시 읽을 수 있게 준비한다. 빌드에는 변환된 `{cdb}/compile_commands.json`과 생성 헤더를 읽기 전용으로 제공한다. 후보별 `{build_dir}`에 obj, 링크 중간물, 로그와 출력을 분리하고 `release_bin` 위치에 새 일반 실행 파일을 회수한다.
3. **원격 실행**. 현장 래퍼와 배치 시스템이 원격에서도 후보별 경로 분리, 입력 읽기 전용, 참조 루트·접속 권한 제한과 정리를 책임진다. 원본 client나 공유 쓰기 캐시를 작업 디렉터리로 쓰지 않는다.
4. **완료와 측정**. 제출 명령이 0으로 끝나도 작업은 대기 중일 수 있다. 동기 래퍼는 실제 빌드 성공과 산출물 회수를 확인한 뒤에만 0으로 종료하고 실패는 비0으로 전달한다. 큐 대기·회수까지 포함해 시간 제한을 정한다. 취소·시간 초과 시 원격 작업 ID로 취소와 회수를 처리하고 강제 종료에 대비해 배치 시스템에도 만료 정책을 둔다. 벤치마크는 노드를 확보한 뒤 워크로드 실행만 재고 큐 대기와 전송 시간은 제외한다.

### 2.3 S0 재사용과 색인 자원 (v0.5.7)

이미 만든 atlas가 있으면 S0 색인을 건너뛴다. S0 스냅샷의 소스와 CDB로 만든 전체 빌드여야 한다.

```sh
atlas-harness run /work/dev/product --config atlas-rsi.toml --vcs p4 \
  --atlas /data/s0-atlas.json --atlas-report /data/s0-report.json \
  --control-bin "$(command -v repo-atlas)" --agent-cmd '/usr/local/bin/local-agent'
```

harness는 `snapshot.id`, `compileConfig.units`와 제어 바이너리의 `repo-atlas cdb units` 결과, `fileHashes`와 S0 파일 해시를 차례로 대조하고 하나라도 다르면 중단한다. `cdb units`가 필요하므로 `--control-bin`은 0.5.7 이상이어야 한다. 통과하면 `baseline-summary.json`에 `indexSkipped=true`, `indexSource="supplied"`, `durationsMs.index=0`이 남는다.

v0.8.0부터 대조 결과 전체를 표로 stderr에 쓰고 `baseline-summary.json`의 `atlasAdopt`에 남긴다. 다른 atlas를 버리지 않으려면 `--atlas-mode`(`[cpp].atlas_mode`)를 고른다.

| 값 | S0와 다를 때 |
|---|---|
| `strict` | 기본값. 중단한다 |
| `partial` | S0 전체를 색인한다. `cache_dir`에 같은 번역 단위가 있으면 다시 파싱하지 않으며 실패한 파싱은 캐시에서 읽지 않는다. CDB의 `directory`가 `source_subdir` 밖이면 캐시 열쇠에 실행별 경로가 들어가 다른 실행과 공유되지 않는다 |
| `candidates-only` | S0 전체를 색인하고 후보만 이 atlas에서 고른다. 파일과 심볼(없으면 이름)이 현재 부모의 함수 하나에만 맞는 후보만 남는다 |

strict가 아니면 atlas 경로 앞의 폴더를 자동으로 떼어 맞춘다. 후보가 여럿이면 `--atlas-strip-prefix`로 지정한다.

보고서는 `--atlas-report`, `[cpp].base_report` 순으로 고른다. `--shard`나 `--pch-warm`이 만든 부분 보고서는 거부한다. 둘 다 없으면 `compileConfig.units`로 포함 헤더 정보 없는 coverage를 만들고 모든 구성에 오류가 없었다고 본다. S0에 이미 오류가 있으면 보고서를 함께 준다.

0.5.3 이하 atlas에는 `compileConfig.units`가 없다. 그 빌드의 전체 보고서를 `--atlas-report`로 주면 보고서의 번역 단위를 위와 같은 방법으로 대조한 뒤 S0에 채운다(v0.6.0). `snapshot.id`가 없거나 다르면 `repo-atlas migrate --atlas old.json --repo <폴더> --snapshot-id <S0_ID> --report old-report.json --out s0-atlas.json`으로 붙인다. S0 ID는 `plan --full`의 `baseline.snapshotId`다.

```toml
[cpp]
jobs = 8                          # 1..=65535
cache_dir = "/scratch/atlas-cache"
fast_pch = true
pch_warm = true
cache_errors = true
max_rss = "24G"
allow_full_reindex = false
```

| 필드 | 동작 |
|---|---|
| `jobs`, `fast_pch`, `max_rss` | `build`와 `update`에 `--jobs`, `--fast-pch`, `--max-rss`로 전달한다. `max_rss`는 Linux에서만 동작하는 소프트 상한이다. |
| `cache_errors` | `build`에 `--cache-errors`로 전달한다. |
| `pch_warm` | S0 전체 빌드 전에 `--pch-warm` 패스를 한 번 실행한다. |
| `cache_dir` | 설정 파일 기준 경로. S0와 후보, 다음 실행이 함께 쓴다. PCH는 형제 디렉터리 `<cache_dir>-pch`에 둔다. 두 경로 모두 원본, prepared_dir, runs, private, P4 인증 경로와 겹치면 거부한다. 생략하면 실행 안의 S0 캐시를 후보가 공유한다. |
| `base_report` | `--atlas`와 함께 쓰는 S0 빌드 보고서. |
| `index_cmd` | `--atlas`가 없을 때 S0 색인을 대신하는 CmdSpec. `index` 단계에서 실행한다. |
| `allow_full_reindex` | false면 라운드 중 update coverage에 영향받는 번역 단위가 빠졌을 때 전체 재색인 없이 그 후보 시도만 기각한다. 새 오류나 실패는 이 값과 상관없이 바로 기각한다(§3). |

`index_cmd`는 `{source_root}`, `{cdb_file}`, `{atlas_out}`, `{report_out}`, `{snapshot_id}`, `{cache_dir}`를 받는다. `{atlas_out}`에 `snapshot.id`가 `{snapshot_id}`인 atlas를 반드시 쓰고 `{report_out}`은 선택이다. 출력은 `--atlas`와 같은 방식으로 대조한다.

```toml
[cpp]
index_cmd = ["/opt/site/index", "{source_root}", "{cdb_file}", "{atlas_out}", "{report_out}", "{snapshot_id}"]
```

`--control-bin`에 npm의 `repo-atlas` 래퍼(JS, Windows의 `.cmd`·`.ps1`)를 주면 플랫폼 패키지의 네이티브 실행 파일을 찾아 고정한다. `LIBCLANG_PATH`가 없거나 비어 있으면 함께 설치된 libclang 패키지를 쓰고 그 경로를 `--resume`에서도 유지한다. 지정한 래퍼의 네이티브 패키지가 없으면 상태를 만들기 전에 실패한다. 일반 실행이나 최초 `--baseline-only`/`--benchmark-only`의 S0가 실패하면 실행 디렉터리의 쓰기 권한을 되돌리므로 `state_root`를 바로 지울 수 있다. 단계 분할 플래그(`--index-only`/`--build-only`/`--test-only`)나 `--resume`으로 나눠 실행해(§4) 끝난 단계가 있으면 다음 `--resume`에 쓰도록 그 단계의 산출물을 읽기 전용으로 둔다. 이때는 쓰기 권한을 직접 되돌린 뒤 지운다.

사내 등록 함수로 만든 커맨드를 `seed`나 `root`로 쓰려면 분석 루트의 `atlas.toml`에 `[[cpp.command_registrars]]`를 적는다. 규칙은 `docs/BUILD-GUIDE.md` 2.8에 있다.

### 2.4 단계별 샌드박스 (v0.5.7)

`sandbox = "bwrap"`에서 `[execution.stage.<name>]`으로 한 단계에만 네트워크나 읽기 전용 경로를 더한다. 이름은 `agent`, `generate`(별칭 `gen`), `cdb`, `index`, `build`, `test`, `measure`, `profile`, `compare`다.

```toml
[execution.stage.agent]
network = true
ro_paths = ["/home/alice/.claude"]

[execution.stage.build]
ro_paths = ["/opt/sdk-build-only"]
```

- `network`의 기본값은 false다. true인 단계만 호스트 네트워크를 쓴다.
- `ro_paths`는 존재하는 절대 경로다. `$HOME` 같은 변수는 펼치지 않는다. 단계별 목록에는 HOME의 **하위 경로**만 쓸 수 있고 HOME 자체와 그 상위는 거부한다. 전역 `execution.ro_paths`는 HOME 하위도 거부한다.
- 원본, prepared_dir, runs, private, `P4TICKETS`, HOME의 `.p4tickets`·`.p4config`·`.p4enviro`와 겹치면 어느 목록에서든 거부한다. 심볼릭 링크 대상과 디렉터리 안쪽도 검사한다. 안에서 찾은 `p4` 실행 파일은 `/dev/null`로 가린다.
- 거부하면 `plan --check-execution`과 `run`이 `code`, `stage`, `path`, `protectedRule`, `reason`, `fix`를 출력한다. 코드는 `sandbox_ro_path_invalid`(상대 경로), `sandbox_ro_path_missing`(없음), `sandbox_ro_path_protected`(보호 경로)다.

### 2.5 커맨드 하나로 범위 좁히기 (v0.5.7)

```toml
[rsi]
seed = ["report_timing"]          # 함수 id, 커맨드 id, 커맨드 라벨, 심볼, 함수 이름
seed_direction = "callees"
seed_depth = 3
include_prefix = ["core/timing/"]

[profile]
root = "report_timing"
```

`run --seed report_timing`처럼 명령줄로도 준다. `run`에서 `seed`만 주면 방향은 `callees`, 깊이는 무제한이다. micro 후보는 시드 범위와 `include_prefix`를 모두 만족해야 한다. macro 후보는 모든 멤버와 편집할 정의 파일이 범위 안에 있어야 한다. 범위 밖 `--target`은 오류이고 재개한 후보에도 같은 범위를 적용한다. v1 설정에서는 `[target]`에 같은 네 필드를 쓴다.

`profile.root`는 그 함수 아래의 호출 사슬만 남겨 비율을 다시 계산한다. `folded`, `perf script`, `firefox`, `dhat` 형식에서 쓴다. CDB 자체를 줄이려면 `repo-atlas cdb slice`를 쓴다. `profile.roots`로 여러 개를 준다. 둘 다 없고 `seed`가 있으면(방향 callees) 시드를 root로 쓰되 호출 사슬이 없는 프로파일에는 적용하지 않는다. `roots`를 여러 개 쓰거나 시드를 root로 쓰려면 `--control-bin`이 0.8.0 이상이어야 한다. 그보다 낮으면 여러 `roots`는 오류이고 시드는 root로 쓰지 않는다.

### 2.6 커버리지와 메모리 프로파일 (v0.9.0)

`repo-atlas ingest-coverage`가 만든 사이드카를 `triage`와 `run`의 `--coverage <PATH>`, v2의 `[rsi].coverage`, v1의 `[target].coverage`로 준다. 명령줄이 설정보다 우선한다. 후보의 테스트 수, `--brief`, 에이전트 프롬프트에 쓰며, 테스트가 없으면 그 까닭을 `brief.testsReason`에 적는다. 값은 atlas의 `zeroTestsReason`(DATA-SCHEMA 14장)과 같다. `--memory`와 `plan --external-links-out`은 이 파일을 가리킬 수 없다.

- 정적 호출 그래프로 함수에 닿는 테스트와 실행된 기록이 있는 테스트가 `confidence: high`의 근거와 선택 테스트가 된다. `high`에는 프로파일 측정값도 있어야 한다. 파일에 짝지어졌을 뿐인 테스트(`file_map`)는 어느 쪽도 되지 않으며 `[file_map]`으로 표시한다.
- v2는 파일의 SHA-256을 실행 지문에 넣으므로 내용이 바뀌면 `--resume`을 거부한다. `plan --redact`는 이 경로도 치환한다. `atlas_mode = "candidates-only"`이면 S0의 함수 ID를 후보를 고르는 atlas의 ID로 옮겨 맞춘다.
- 메모리 후보는 힙 피크에 살아 있는 양(`peakLivePct`)으로 먼저 고른다. 피크 전에 모두 해제된 할당(`peakLivePct`가 0, churn)은 버리지 않고 그 뒤에 할당 비율 순으로 둔다. macro 묶음은 피크에 살아 있는 멤버가 하나도 없을 때만 churn으로 점수를 매긴다.
- CPU 후보는 `selfPct`에 `externalSelfPct`(부른 외부 리프의 몫)를 더해 고른다. `folded`·`perf-script` 프로파일에 `externalCallees`(v0.10.0)가 있으면 `triage --brief`의 `evidence`와 에이전트 프롬프트에 상위 3개 외부 심볼이 `(via ...)`로 함께 표시된다.

### 2.7 대형 저장소 처리량과 RSI 수율 옵션 (v0.10.0)

- **`execution.compiler_cache_dir`**: 호스트의 공유 컴파일 캐시 폴더(설정 파일 기준 상대 경로 허용, `$HOME` 자체·상위와 원본·`private/` 중첩 금지; `~/.cache/ccache` 같은 `$HOME` 하위 폴더는 허용). `Stage::Build`에만 쓰기 가능 마운트되며 `[execution.env]`에 없는 키에 한해 `CCACHE_DIR`, `CCACHE_BASEDIR=<slot work>`, `CCACHE_NOHASHDIR=1`을 주입해 S0·후보 슬롯·라운드 간 `ccache` 재사용을 가속한다(`final_verify`의 clean build는 `CCACHE_DISABLE=1`을 주입해 캐시 없이 깨끗하게 재빌드한다). S0 설정 지문에 포함된다.
- **`execution.fast_test`**: 빌드 통과 후 벤치마크 전에 실행하는 빠른 사전 필터(`Stage::Test`). `{selected_tests_file}`(테스트 이름 1줄 1건 파일)이나 `{selected_tests_regex}`(정규식, 24KB 초과 시 스킵)를 쓰면 선택된 테스트가 비어 있을 때 자동으로 건너뛰고, 두 플레이스홀더가 없는 고정 스모크 명령이면 항상 실행한다. 비0 종료 시 벤치마크를 생략하고 기각한다. 에이전트 지문 범위이므로 `--baseline-only` 이후 `--resume`에서 S0 재실행 없이 켤 수 있다.
- **`rsi.build_concurrency`**: `beam_width > 1` 배치에서 동시에 실행할 `build` 수 상한(1 이상). 에이전트·검증은 병렬 진행하고, 벤치마크 측정 중에는 다른 슬롯의 빌드를 막아 측정을 보호한다. 결과는 완료순으로 검증하되 `log.jsonl`과 동점 승자 순서는 항상 작업 순서(`slot-0-`, `slot-1-`, …)로 결정적이다.
- **`rsi.carry_over_on_error = true`**: `max_attempts >= 2`와 함께 사용한다. 빌드·`fast_test`·`tests`가 시간 초과나 holdout 노출 없이 실패하면, 다음 시도를 새 클린 슬롯(빈 `build` 폴더)에서 직전 동결 트리(`work/<slot>/src`, 에이전트 편집 트리는 `work/<slot>/edit-src`) 위에서 시작하고 실패 단계와 오류 상세(최대 2,000바이트)를 프롬프트에 전달한다. `freeze` 정책 위반·시간 초과·holdout 관련 실패·`reapply`에는 적용하지 않는다.
- **`rsi.reprofile_on_promote = true`**: CPU 또는 메모리 프로파일 명령이 설정된 실행에서 한 그룹이 승격에 성공하면 같은 라운드의 나머지 구 그룹을 건너뛰고 즉시 다음 라운드로 넘어가 새 승격 바이너리로 재프로파일과 `ProfileDiff`를 계산한다(프로파일 미설정 시 동작 변화 없음).

### 2.8 운영 안정화·비용 상한·MCP 사이드카 자동 연동·`init` (v0.11.0)

- **`atlas-harness init <REPO> [--out <DIR>]`**: `<REPO>`를 읽기 전용으로 점검해 바로 편집 가능한 v2 `atlas-rsi.toml`과 POSIX `/bin/sh` 스타터 `tools/{build,test,measure}.sh`(Linux `bwrap` 미감지·차단 시 `tools/sandbox.sh` 포함; Windows에서는 설정 진단까지 검증하며 실행 래퍼는 환경에 맞게 바꾼다)를 생성한다. 쓰기 전에 메모리에서 `ConfigV2::diagnostics`를 검증하고 대상 파일이 하나라도 이미 있으면 덮어쓰지 않고 거부한다. CMake 저장소에 CDB가 없으면 `cpp.cdb_cmd`와 `path_map = ["{tmp}/cdb={build_dir}"]`를 함께 출력하며(단, `-DNAME=/abs/...` 매크로 인자에 configure 경로를 박아 넣는 저장소는 CDB remap 치환 대상이 아니므로 별도 처리가 필요하다), 기존 CDB가 있으면 절대 경로 `compile_commands`와 `path_map = ["<abs_repo>={workspace}"]`를 출력한다.
- **`execution.agent_timeout_seconds`**: `Stage::Agent`에만 적용되는 시간 제한(미설정 시 `command_timeout_seconds` 사용). `Stage::Agent`는 stdout을 `reports/<slot>/attempt-<N>/agent.log`에 실시간 flush하므로 시간 초과 시에도 부분 로그가 보존된다. `--agent claude`는 `--output-format stream-json --verbose`, `--agent codex`는 `--json`으로 실행해 토큰·비용을 집계한다.
- **`rsi.max_cost_usd`**: 누적 에이전트 비용 상한(USD). 새 에이전트 배치를 시작하기 전에만 검사하므로 이미 검증을 마친 승자는 버리지 않고 승격한 뒤 `stopReason = "max_cost_usd"`로 종료하며, `--resume` 시 `budget.json`의 누적 비용·토큰을 이어받는다. 보고서(`report.json`/`report.md`), `status`, `progress.jsonl`(`attempt_done`의 `costUsd`/`tokens`)에 집계와 `$/win`이 표시된다. 최종 `result` 이전에 시간 초과된 Claude 턴은 토큰만 집계되고 USD는 집계되지 않으며, `--agent codex`(USD 미보고)나 `--agent agy`(usage 미보고, v0.12.0)와 함께 설정하면 시작 시 오류로 거부한다(USD를 출력하지 않는 `--agent-cmd`는 집계되지 않는다).
- **MCP `--metrics`/`--coverage` 자동 연동**: `--agent claude|codex` 실행 시 라운드 프로파일(`metrics-<round>.json` 또는 `--metrics`)과 커버리지 사이드카(`--coverage`/`rsi.coverage`)를 `private/` 불변 일반 파일 사본으로 준비해 `repo-atlas mcp`에 자동 전달한다(`bwrap`에서는 `/atlas/metrics.json`, `/atlas/coverage.json` 읽기 전용 마운트).
- **GoogleTest `DISABLED_*`, GCC `[abi:...]`, 후보 슬롯 자동 정리**: GoogleTest JUnit XML의 `status="notrun" result="suppressed"`(및 구버전 `DISABLED_` 이름)를 `Error`가 아닌 `Disabled`로 파싱해 정상 승격을 막지 않으며, `ingest-profile`은 GCC `[abi:cxx11]` 등의 ABI 태그를 정규화한다. 완료·기각·조기 종료된 후보 슬롯(`work/slot-*`)은 매 시도 시작과 최적화 종료 시 자동으로 unseal 후 삭제한다(`private/work-host/<slot>` 감사 로그는 유지).

### 2.9 실전 격리·에이전트 제어·예산 재개 및 학습 고도화 (v0.12.0)

- **`.git` 자동 격리**: `baseline = "prepared"`, `prepare`, `p4_have` `external_inputs` 워크는 모든 깊이의 `.git`(디렉터리·worktree 파일·심볼릭 링크)을 건너뛰어 `edit-src` 내 `git status` 등으로 인한 `binary edit .git/index` 오기각을 방지한다(`v0.11.0` 이전 `prepared_manifest`의 `.git` 파일 행도 호환 무시).
- **`--effort <low|medium|high|xhigh|max>`**: `--model`과 동일하게 `--agent claude|codex|agy` 프리셋 전용 CLI 옵션으로 추론 강도를 전달한다(`claude`/`agy`는 `--effort`, `codex`는 `-c model_reasoning_effort=...`). 값이 있을 때만 `agent_config_sha256`에 포함되며 `--baseline-only`/`--benchmark-only` 전환 시 지정할 수 있다.
- **`rsi.max_tokens` & 예산 상향 `--resume`**: 누적 총 토큰(`input + output + cache_read + cache_write`, cache read 포함이므로 보통 수백만 단위)이 상한에 도달하면 새 에이전트 배치를 시작하지 않고 `stopReason = "max_tokens"`로 종료한다(`claude`·`codex` 모두 지원, `--agent agy`는 시작 시 거부). `rsi.max_cost_usd`와 `rsi.max_tokens`는 S0·에이전트 지문 양쪽에서 제외되어, 예산으로 멈춘 실행에서 상한을 올리거나 제거한 뒤 `--resume`하면 S0 재실행 없이 중단 라운드부터 이어 실행한다(상한을 올리지 않으면 에이전트 호출 없이 즉시 재종료; `v0.11.0`에서 `max_cost_usd`를 켠 기존 실행은 `v0.11.0`으로 마무리해야 한다). `--model`, `--effort`, `agent_timeout_seconds`, `fast_test`, `seed` 등 비-예산 에이전트 설정은 `--baseline-only`/`--benchmark-only` 전환 시에만 변경할 수 있고 RSI 시작 후에는 지문으로 고정된다.
- **Diff-Digest 학습 메모리 & train oracle 신호 복구**: v1/v2 모두 각 시도의 결정론적 diff 요약(`edit`, 최대 400자, LLM 호출 0회)을 `log.jsonl`(빌드 실패 행의 `changedFiles`/`stats` 포함)과 `rsi-memory.jsonl`에 기록해 재시도·교차실행 프롬프트에 표출한다. holdout 기각 행의 `edit`은 투영 단계에서 제거해 holdout 정보 누출을 차단한다. train 워크로드의 oracle mismatch 원문(`expected N bytes, got M bytes, first difference at byte offset K`)도 `measurement_failed`로 뭉개지 않고 그대로 전달한다.
- **v2 탈진 후보 필터링 & 토너먼트 전략 로테이션**: v2가 시도 행에 `fnHash`를 기록해 이전 라운드에서 `max_attempts`를 소진한 후보를 동일 해시인 동안 다음 라운드 큐에서 제외한다(`--atlas-mode candidates-only`의 `ParentMap` 마이크로·매크로 해시 포함, `reapply` 행 제외). 단일 후보 다중 arm 토너먼트(`beam_width > 1`)에서는 arm별로 서로 다른 `Strategy:` 힌트를 프롬프트에 주입하고 `log.jsonl` `strategy`와 교차실행 메모리에 기록한다(`beam_width = 1`에서는 미기록).

## 3. 래퍼 계약

각 명령은 완료까지 기다려야 한다. 큐에 제출한 뒤 바로 0을 반환하면 다음 단계가 새 결과 파일을 찾지 못한다. 배치 환경에서는 래퍼가 실제 작업의 종료, 산출물 수집과 취소까지 책임진다. 테스트의 명시적 예외를 제외하면 성공 종료 코드는 0이다. 시간 초과 시 Unix는 프로세스 그룹에 TERM을 보내고 최대 5초 뒤 KILL을 보낸다. Windows는 `taskkill /T /F`로 트리를 회수한다. 시간 초과 후보는 `tainted=true`로 기록한다.

### 소스, CDB와 빌드

`{workspace}`는 복사된 트리의 루트다. 에이전트는 수정 가능한 원본 사본에서 실행한다. 검사 후 동결한 소스로 아래 단계를 수행한다. `{tmp}`는 임시 공간, `{reports}`는 시도별 결과 디렉터리다. Windows에서 확장된 절대 경로가 `\\?\`로 시작할 수 있으므로 경로를 이어 붙일 때 네이티브 구분자를 쓴다. TOML 리터럴 문자열 `'{build_dir}\app.exe'`를 사용할 수 있다.

1. `cpp.gen_cmd`가 있으면 `{gen_dir}`에 후보별 헤더를 쓴다. 생성된 파일에 원본 절대 경로를 포함하는 include를 남기지 않는다. 고정 헤더는 `static_generated_inputs`로 제공한다.
2. `cpp.cdb_cmd`는 `{cdb_out}`에 JSON 배열을 쓴다. 예를 들면 `[{"directory":"/src","file":"product/core/a.cc","arguments":["clang++","-c","product/core/a.cc"]}]`와 `path_map=["/src={workspace}"]`를 함께 사용한다. `arguments` 대신 `command`도 가능하다. 상대 경로는 각 항목의 directory에서 해석한다. `@rsp`와 중첩 response 파일은 변환 시 읽을 수 있어야 한다. `/I`, `/FI`, include, compiler, directory, file 등에 원본 경로가 남거나 rsp를 찾지 못하면 빌드 전에 중단한다. 변환한 DB는 `{cdb}/compile_commands.json`에 있다.
3. `execution.build`는 `{build_dir}` 아래에 새 일반 파일 `release_bin`을 만든다. 예제의 `tools/build.sh`처럼 빌드 디렉터리를 인자로 받으면 된다. 테스트와 측정에서 `{bin}`은 동결한 실행 파일이다.
4. 분석은 실행 시작 시 복사한 `repo-atlas`로 수행한다. build와 update에 `--no-git --no-cmake --report`를 전달한다. 변경 목록은 `--changed-files-json` 문자열 배열로 보낸다. S0와 부모에 모두 있던 번역 단위의 오류와 파싱 실패는 허용한다. 새 오류나 실패, 후보가 영향을 준 TU의 파싱 실패는 재색인 없이 기각한다(v0.6.0). 기존 실패를 허용하려면 제어 바이너리가 0.6.0 이상이어야 한다. 수정 TU 또는 헤더 영향 TU가 coverage에서 빠졌으면 전체 분석을 재시도한다. `cpp.allow_full_reindex=false`면 재시도 없이 그 시도를 기각한다. 누락·실패가 계속되거나 그래프 검사가 실패하면 승격하지 않는다.
5. 프로파일 명령은 `{profile_bin}` 또는 `{bin}`으로 현재 실행 파일을 사용하고 `{profile_out}` 또는 `{out}`에 `repo-atlas ingest-profile --input`이 읽을 프로파일을 쓴다. CPU와 메모리 채널을 함께 주면 합친다. 채널마다 유효한 기록이나 매핑된 함수가 0건이면 프로파일 오류로 중단한다. 후보가 없으면 보고서의 `no_candidates`, 분석 범위, 프로파일과 함수 ID를 확인한다.

에이전트는 기존 파일의 내용만 바꿀 수 있다. 추가, 삭제, 링크와 권한 변경은 종류와 경로를 적어 기각한다. `workspace.new_files="discard"`면 새 일반 파일과 그 뒤 비어 있는 새 폴더만 지우고 검증을 계속하며 지운 경로를 `log.jsonl` 행의 `discardedFiles`에 남긴다. 나머지 변경은 그대로 기각한다.

### 전체 테스트

`extra_check`가 있으면 먼저 실행한다. 테스트 래퍼는 매번 `{test_report}`에 새 일반 파일을 작성한다. `test_format="json"`의 최소 형태는 아래와 같다.

```json
{"tests":[{"suite":"math","classname":"Compute","name":"T1","status":"pass"}]}
```

`suite`와 `classname`은 생략하면 빈 문자열이다. `name`은 공백일 수 없다. 상태는 `pass`, `fail`, `timeout`, `error`, `skip`, `disabled` 중 하나다. 빈 배열, 중복 (suite, classname, name), 파싱 실패, 누락된 보고서, 프로세스 신호 종료는 실행 오류다. 비0 종료라도 유효한 보고서에 fail/timeout/error가 있으면 해당 결과를 수집한다. 기존 실패를 포함한 S0도 이 방식으로 기록한다. 보고서를 만들 수 없으면 `test_format="exit-code"`(v0.8.0)를 쓴다. 명령 전체를 테스트 하나로 보고 종료 코드 0만 통과로 친다. 어느 테스트가 새로 실패했는지는 구분하지 못한다.

`junit`과 `ctest`는 JUnit XML을 읽는다. CTest라면 `ctest --test-dir "{build_dir}" --output-junit "{test_report}"`를 argv로 전달한다. 예시는 다음과 같다.

```xml
<testsuite name="math">
  <testcase classname="Compute" name="T1"><failure message="Failed"/></testcase>
  <testcase classname="Compute" name="T2"/>
</testsuite>
```

`notrun`과 SEGFAULT 등 비정상 종료는 error, Timeout이나 `***Timeout`은 timeout으로 처리한다. 후보에 timeout/error가 하나라도 있으면 탈락한다. fail은 S0와 현재 부모 **양쪽에서 같은 키가 fail**일 때만 허용한다. 기존 키의 누락, pass에서 skip/disabled로의 후퇴도 기각한다. 새 실패와 기존 실패의 총수가 같아도 결과는 같다.

### 워크로드, 비교기와 성능

각 `[[workloads]]`의 `cmd`는 인자 단위로 분리한 뒤 변수를 치환한다. 셸 파이프나 리다이렉션은 드라이버 파일에 둔다. 실행 디렉터리는 개별 명령 cwd, workload cwd, execution.cwd 순으로 정한다. `{corpus}`는 `--corpus` 입력이고 `{out}`은 매 실행의 전용 출력 파일이다.

- `stdout-equal`은 표준 출력 바이트, `file-equal`은 `{out}` 바이트를 S0 정답과 비교한다. 공백과 개행도 포함한다.
- `custom`은 `{out}`을 만들고 workspace 외부에 있는 비교기를 실행한다. `{expected}`는 읽기 전용 S0 정답, `{actual}`은 이번 출력이다. 종료 0만 일치다. `comparator_version`을 고정하거나 `comparator_version_cmd`를 실행해 종료 0과 비어 있지 않은 UTF-8 표준 출력을 제공한다.

```toml
[[workloads]]
name = "image"
cmd = '"{bin}" "{corpus}/sample" "{out}"'
oracle = "custom"
comparator = { argv = ["/opt/tools/check", "{expected}", "{actual}"], cwd = "{workspace}" }
comparator_version_cmd = ["/opt/tools/check", "--version"]
```

`execution.benchmark`는 한 번의 측정을 담당한다. `{workload}`는 이름이고 `{workload_argv_json}`은 완전히 치환된 **JSON 문자열 배열 파일의 경로**다. 예를 들어 `["/bench/after-bin","/data/in put","/run/out"]`을 argv 그대로 실행한다. `{workload_cmd}`는 hyperfine 호환 인용 문자열이다. `{before_bin}`과 `{after_bin}`은 읽기 전용이며 bwrap에서는 각각 `/bench/before-bin`과 `/bench/after-bin`이다. 이번 시행에 사용할 `{bin}`은 harness가 선택한다.

측정기는 작업의 종료 코드를 확인하고 `{measure_out}`에 새 JSON 일반 파일을 쓴다. 파일 비교 모드에서는 매 시행에 `{out}`도 생성한다. [예제 측정기](../examples/p4-cpp-rsi/tools/measure.sh)는 표준 출력 비교용이다.

```json
{"time_wall_clock":0.031,"instructions":1200000,"memory_peak_resident":8388608}
```

`time_wall_clock`(초)은 필수다. `instructions`는 명령어 수, `memory_peak_resident`는 최대 RSS(바이트)다. memory와 pareto는 RSS가 필요하다. 모든 제공 수치는 유한한 양수여야 하며 빠진 선택 지표는 키를 생략한다. 기본 hyperfine 경로는 `--shell=none --runs 1 --metrics ... --export-json`을 사용하고 `results[0].measurements[0].time_wall_clock.value` 등 지표별 value를 읽는다. 이 형식을 지원하지 않는 환경에서는 측정기를 지정한다.

S0 사전 측정에 instructions가 없으면 그 워크로드는 wall로 고정된다. instructions로 고정한 뒤에는 누락 시 기각한다. v0.9.0부터 Unix의 기본 hyperfine 경로는 S0에서 instructions를 한 번 요청해 보고, 호스트가 세지 못한다고 답하면 wall로 다시 잰다. 워크로드 자체의 실패는 여기에 들지 않는다. S0에서 instructions로 고정한 워크로드는 뒤에 셀 수 없게 되어도 wall로 바꾸지 않는다. 실제 지표와 요청한 지표는 함께 적는다. S0 측정(`baselineSummary.workloads[]`)에서는 `metric`과 `requestedMetric`, 후보의 A/B 측정과 `finalVerify`의 `workloads[]`에서는 `timeMetric`과 `requestedTimeMetric`이다. A/B 쌍은 개선율과 양측 Wilcoxon 부호순위 검정에 사용한다. train에서 목적에 맞는 개선이 하나 이상이고 p < 0.05여야 한다. `ab_pairs`는 6 이상을 권장한다. 점수는 train 개선율의 `weight` 가중 평균이다. holdout은 train을 모두 잰 뒤에 재고 점수에 넣지 않으며 회귀 한도를 검사한다. 에이전트 프롬프트와 메모리에는 holdout의 이름과 수치를 넣지 않으며 기각 사유도 `holdout_regression`이나 `holdout_failed`로만 적는다. instructions 기준이어도 wall 회귀를 함께 본다.

holdout의 이름, 역할이나 수치는 다음 운영자용 파일에 남는다. 공유하기 전에 확인한다. 설정 파일 자체에도 이름과 명령이 있다.

| 위치 | 남는 것 |
|---|---|
| `private/log.jsonl` | 행의 `holdouts` |
| `private/report.json`, 결과 디렉터리의 `report.json`과 `report.md`(`.bundles/` 포함) | 위 기록, `baselineSummary`와 `finalVerify` |
| `private/baseline-summary.json` | 모든 워크로드의 S0 첫 측정값 |
| `private/run_fingerprint.json` | 워크로드별 역할(`workloadRoles`)과 비교기 지문 |
| `private/s0-progress.json` | 단계별 지문의 `workload_roles`, `comparator_validator_sha256.<이름>` |
| `private/baseline/metrics.json`, `private/baseline/<이름>.out` | S0에서 고정한 지표, 정답 출력 |
| `private/work-host/<slot>/attempt-<n>/row.json` | 통과한 시도의 측정값(`holdouts` 포함) |
| `private/snapshots/s<N>/meta.json` | 승격한 시도의 기록 `record`(`holdouts` 포함) |
| `private/snapshots/s0/reports/attempt-0/trial-<이름>-<순번>/` | S0 측정 한 번마다의 출력과 측정 파일 |
| `work/<slot>/reports/attempt-<n>/trial-<이름>-<순번>/`, `private/final-verify/` | 측정 한 번마다의 출력과 측정 파일 |
| v1의 `.atlas-harness/log.jsonl`, `runs/<ID>/workloads.json`, `runs/<ID>/baseline/`, `runs/<ID>/beam/batch.json` | 기록, 역할, 정답 출력, 통과한 시도의 측정값 |
| v1의 `.atlas-harness/runs/<ID>/scratch/`, `runs/<ID>/beam/b<i>/scratch/` | 워크로드별 출력(`baseline-<이름>.out`, `oracle-<이름>.out`, `bench-<이름>.out`)과 마지막 측정 파일 `hf.json` |

### 샌드박스

기본 bwrap은 에이전트도 네트워크와 PID 네임스페이스를 분리하고 호스트 홈, 원본 경로, P4 티켓을 노출하지 않는다. `ro_paths`에 추가 도구와 SDK를 절대 경로로 지정하되 원본, HOME, P4TICKETS, private과 겹치지 않게 한다. 한 단계에만 필요한 경로와 네트워크는 §2.4로 연다. 자식 환경에서 P4 키는 제거하고 `P4CONFIG=__atlas_harness_disabled__`, `P4PORT=disabled:0`, `P4CLIENT=__disabled__`, `P4TICKETS=/nonexistent`로 재설정한다. 다른 환경변수는 상속될 수 있으므로 비밀값이 없는 환경에서 시작한다.

§2.2의 custom 래퍼에서 `--`는 구분자가 필요할 때 명시한다. 별도 JSON 봉투나 자동 마운트는 없다. 실행 cwd는 대상 명령이 결정한다. 표준 입출력과 종료 상태를 전달한다. 원본·private·인증 자료와 P4 접근을 차단하고 각 명령에 필요한 임시·결과 경로만 쓰도록 한다. 단, `sandbox = "custom"`에서 `--agent claude` 또는 `--agent codex`(MCP 서버 기동)를 쓰면 에이전트 단계가 `<run_dir>/private/control-bin`과 `<run_dir>/private/snapshots/*/base.json`을 읽기 전용으로 열 수 있어야 한다(v0.10.0부터 비-bwrap 에이전트는 슬롯마다 바이너리와 `base.json`을 복사하지 않고 이 경로를 직접 참조한다). 두 실행 파일, 정답과 corpus는 읽기 전용으로 제공한다. 원격 에이전트에는 필요한 목적지만 허용한다. 단순 전달 스크립트는 격리를 제공하지 않는다.

## 4. 재개, 검토와 로컬 검증

v2에서는 에이전트 없이 S0부터 검증할 수 있다.

```sh
atlas-harness run /work/dev/product --config atlas-rsi.toml --vcs p4 --baseline-only
atlas-harness run /work/dev/product --config atlas-rsi.toml --vcs p4 --resume --agent-cmd local-agent
```

첫 명령은 수집·CDB 생성·인덱싱·빌드·테스트·측정 후 `stopReason="baseline_only"`로 종료한다. `private/baseline-summary.json`과 `report.json`의 `baselineSummary`에 단계별 시간(ms), 테스트 통과·실패 수, 지표·첫 측정값·oracle 해시가 남는다. 개별 실패는 비교 기준에 포함한다. 빌드·테스트 실행기·측정 실패 시 중단되며 비공개 요약에서 `failedPhase`와 종료 코드·출력 끝부분을 담은 `failedDetail`(v0.6.0)을 확인한다. 두 번째 명령은 S0 설정과 입력을 그대로 유지한 채 1라운드부터 시작하고 누적 시간을 이어 간다. 한 번 기록된 에이전트, 모델과 대상은 재개할 때도 같아야 한다.

S0를 나눠 실행하려면(v0.8.0, v2 전용) `--index-only`, `--build-only`, `--test-only`, `--benchmark-only` 중 하나를 주고 다음 단계를 `--resume`과 함께 실행한다. 앞의 셋은 요약 JSON을 표준 출력에 쓰고 결과를 내보내지 않는다. 공통 필드는 `run`, `stopReason`, `completedStages`, `durationsMs`, `elapsedSeconds`, `testExitCode`다. `testExitCode`는 테스트 명령의 실제 종료 코드이고 테스트 전에는 null이다. `--test-only`는 `verdict`(`pass` 또는 `fail`)와 `tests`(`total`, `pass`, 실패한 이름의 배열 `failing`)를 더한다. 진행 상황은 S0가 끝날 때까지 `private/s0-progress.json`에 남는다. 끝난 단계는 입력과 산출물의 해시를 확인한 뒤 건너뛰고, 달라졌으면 중단한다. 테스트가 빌드 폴더에 새 파일을 더하는 것은 괜찮지만 빌드가 만든 파일을 바꾸거나 지우면 중단한다. `--benchmark-only`는 `--baseline-only`와 같은 지점에서 멈추며, 그 뒤 플래그 없는 `--resume`이 1라운드를 시작한다.

시도 결과는 `state_root/rsi-memory.jsonl`(v1은 `.atlas-harness/rsi-memory.jsonl`)에 쌓인다. 다음 실행은 이 기록의 교훈을 프롬프트에 넣고 두 라운드 이상 통과하지 못한 후보를 큐 뒤로 보낸다. `--memory <PATH>`로 원본 밖의 다른 파일을 쓰고(coverage 사이드카처럼 `schema`가 `repo-atlas`로 시작하는 파일은 거부한다), `--no-memory`는 읽지도 쓰지도 않으며, `--retry-memory`는 순서를 미루지 않는다. 실행을 시작할 때의 기록을 `memory-snapshot.json`에 고정하므로 재개할 때는 같은 옵션을 준다. holdout의 이름과 수치는 기록하지 않는다.

후보를 따로 좁혀 볼 때는 `atlas-harness triage base.json --mode struct --include-prefix core/ --seed main --direction callees --depth 2`를 쓴다. 반복한 접두사와 `--files-from <PATH>`의 파일 목록을 합친 뒤 시드 탐색 결과와 교차한다. `-`는 표준 입력이며 빈 줄과 `#` 주석은 무시한다. 시드는 여러 개 지정할 수 있고 기본 방향은 `both`, 깊이는 1이다. `--time-budget <초>` 초과 시 `incomplete=true` 객체 하나를 출력하고 코드 1로 종료한다. `--brief`(v0.8.0)는 JSON의 후보마다 근거, 가설, 부수 효과, 관련 테스트를 담은 `brief`를 붙인다. `--format markdown`은 같은 내용을 Markdown으로 출력하며 `--brief`를 따로 줄 필요가 없다.

`beam_width`가 2 이상이고 한 후보만 남으면 같은 함수의 여러 대안을 비교해 하나만 승격한다. 다른 함수들이 병렬로 통과하면 최상위 후보를 먼저 승격하고 나머지 패치는 새 부모 위에서 다시 검증한다. 재검증이 실패하면 직전 승자를 유지한다.

`max_attempts`가 2 이상이면 다음 시도가 앞선 변경을 이어 갈 수 있다(v0.9.0). v1은 worktree에 남은 변경의 `diffStat`을 프롬프트에 더한다. v2는 train 성능만 기준에 못 미치고 holdout은 통과한 시도(Stage 2b)에 한해, 같은 후보의 바로 다음 시도를 그 변경 위에서 시작하고 `diffStat`과 train 측정값을 준다. 에이전트는 그 위에 두 번째 최적화를 쌓거나 되돌릴 수 있다. 설정은 필요 없다. 그 밖의 실패, 승격으로 부모가 바뀐 뒤, `--resume` 뒤에는 부모 스냅샷에서 시작한다.

중단 시 **동일한 run 명령에 `--resume`**을 추가한다. `state_root/runs/<id>/private`의 `run_fingerprint.json`으로 S0, 설정, CDB와 rsp, 생성 입력, corpus, 비교기 버전, 검증 실행 파일 등을 확인한다. `current.json`의 조상 체인과 해시를 확인한 뒤 누락된 마지막 승격을 `log.jsonl`에 한 번만 복구한다. `budget.json`의 누적 시간과 라운드를 이어 간다. 지문이 달라졌다면 기존 기록을 유지하고 새 상태·출력 경로로 실행한다.

`report <state_root> --run <id> --format md|json`으로 특정 실행을 조회한다. 결과 디렉터리에는 `baseline.json`, `accepted.patch`, `changes.json`, `report.md`, `report.json`이 있다. 기존 사용자 파일은 유지한다. 다른 실행 소유의 결과나 소유 표시 없는 예약 이름(`current`, `.bundles`, 결과 파일 등)이 있으면 덮어쓰기를 거부하므로 새 출력 경로를 쓴다.

v0.9.0부터 v2의 `report.md`는 시도별 표(`diffStat`, 걸린 시간, 사유)와 워크로드별 표를 담고, 개선율에 A/B 쌍의 최솟값과 최댓값을 `+5.00% (+3.10..+6.40%)`처럼 붙인다. JSON 필드는 `minSpeedupPct`, `maxSpeedupPct`, `minRssReductionPct`, `maxRssReductionPct`다. 이 범위가 있는 v1 기록에는 라운드 요약 표가 더해진다.

### 진행 상태 보기 (v0.9.0)

```sh
atlas-harness status /scratch/rsi
atlas-harness status /scratch/rsi --run <ID> --format json
atlas-harness run /work/dev/product --config atlas-rsi.toml --vcs p4 \
  --agent-cmd local-agent --progress-jsonl /scratch/progress.jsonl
```

`status <PATH> [--run <ID>] [--format text|json]`는 v1 저장소, v2의 state_root·실행 디렉터리·결과 디렉터리를 읽기만 한다. `--run`이 없으면 마지막 실행이다. JSON의 `schema`는 `atlas-harness-status/1`이다.

| `state` | 의미 |
|---|---|
| `in_progress_s0`, `partial_s0`, `failed_s0` | S0의 끝난 단계가 없음, 일부 단계가 끝남(`completedStages`), 실패(`failedPhase`, `failedDetail`) |
| `in_progress_rsi` | 라운드 진행 중(`phase="optimize"`), 또는 라운드는 끝났고 최종 검증과 결과 내보내기가 남음(`phase="finalizing"`) |
| `completed` | v2는 보고서까지 썼고 v1은 최종 검증을 기록했으며 진행 중인 배치가 없음. `stopReason`과 `finalVerifyPassed`를 확인한다. `final_verify` 없이 끝난 v1 실행은 `in_progress_rsi`로 남는다 |
| `in_progress_legacy` | 끝났는지 기록하지 않는 v1 실행 |

`in_progress`는 끝나지 않았다는 뜻이며 프로세스가 살아 있는지는 알려 주지 않는다. `unrecordedSlots`는 실행 중이거나 중단되어 결과가 기록되지 않은 슬롯이다.

`run --progress-jsonl <PATH>`는 `atlas-harness-progress/1` 이벤트를 한 줄에 하나씩 쓴다. 첫 줄은 `schema`와 `runId`가 있는 `run_start`다. `round_start`/`round_end`, `attempt_start`/`attempt_stage`/`attempt_done`, `candidate_promote`, `final_verify_start`/`final_verify_done`, `run_end`는 v1과 v2가 함께 쓴다. S0 단계를 알리는 `s0_stage_start`/`s0_stage_done`은 v2만 쓴다.

- 새 파일이어야 한다. `--resume`이면 `runId`가 같은 진행 파일에 이어 쓰고, 다른 실행의 파일이면 거부한다. 소스, 출력과 다른 입력 경로 안에는 둘 수 없다. v2는 `state_root` 전체, v1은 Git 저장소 전체와 `.atlas-harness`, 그리고 beam의 각 작업까지 포함한 빌드 결과의 위치(`--target-dir`, `build_dir`, `compile_commands`, 설정한 실행 파일)도 거부한다. 링크는 대상이 아직 없어도 따라가서 실제 위치로 판단한다.
- 두 출력 모두 holdout의 이름, 수치, 오류를 쓰지 않는다. S0 측정 실패는 `baseline_measurement_failed`로만 적는다. 자세한 내용은 `private/`와 보고서에서 확인한다.

에이전트의 stdout과 stderr는 승격, 기각, 비0 종료, 시간 초과와 무관하게 시도마다 `<run_dir>/reports/<slot>/attempt-<n>/agent.log`에 남는다. `<run_dir>`은 `state_root/runs/<id>`다. `log.jsonl`의 `commit`과 `reject` 행은 `agentLog`에 이 상대 경로를 적는다. 에이전트를 실행하기 전에 실패한 시도에는 없다.

1. `stopReason`, `chain`, 후보별 `reason`, `finalVerify`를 확인한다. 최종 재검증 실패는 보고서에 남고 기존 승격을 취소하지 않는다.
2. `originalClientDrifted`가 참이면 현재 client와 기준본 차이를 먼저 조사한다. `changes.json`의 action, path, depotFile, haveRev, beforeSha256, afterSha256, acceptedRound, acceptedCandidate를 확인한다. prepared에서 P4 메타데이터는 null이다.
3. **별도의 깨끗한 S0 복사본 루트**에서 `patch -p1 --dry-run < /scratch/rsi/export/accepted.patch`로 검사한다. 실제 적용과 리뷰, P4 등록은 사용자가 별도로 관리한다.

### 로컬 p4d 시험

PATH에서 `p4 -V`와 `p4d -V`를 확인한 뒤 저장소 루트에서 실행한다.

```sh
cargo test --locked -p atlas-harness --test e2e p4_rsi::optional_real_p4d_smoke -- --nocapture
```

둘 중 하나라도 없으면 스킵 메시지를 출력한다. 시험은 임시 데이터베이스와 loopback 포트에서 `p4d`를 실행하고 그 서버에만 시험용 client와 초기 리비전을 만든다. 이후 `plan --full`과 `max_rounds=0`인 have 실행으로 실제 수집을 확인하고 서버를 종료한다. 기존 client나 서버를 준비할 필요가 없다. 전체 인수 검사는 같은 명령에서 테스트 필터를 `p4_rsi`로 바꿔 실행한다.

### P0 범위

기존 일반 텍스트 파일의 편집만 내보낸다. 사전 준비한 P4 client 풀, 비동기 제출·조회·취소·회수 어댑터, P4 changelist·shelve 전달, submitted 또는 pending·shelf 기준본, 파일 추가·삭제·이동, 실행 비트·키워드 확장·독점 잠금·바이너리 편집, 여러 View를 넘나드는 이력 매핑은 P1/P2 범위다.
