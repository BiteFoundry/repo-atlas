---
name: repo-atlas
description: "Repo Atlas MCP 서버(atlas_* 도구 11개)로 코드베이스의 호출 그래프를 탐색하고, 리팩터링·성능 후보 선정, 영향 범위 파악, 전후 검증을 한다. atlas-harness로 후보마다 에이전트를 돌리고, 같은 데이터로 오프라인 단일 HTML 지도도 만든다. Use for /repo-atlas, '영향 범위 알려줘', '리팩터링 후보', '성능 병목 후보', '호출자 찾아줘', 'repo 지도 만들어줘', 'codebase map'."
---

# Repo Atlas

`repo-atlas build`가 만든 atlas-data(정적 호출 그래프 스냅샷 하나)를 MCP 도구로 읽는다. 도구는 모두 읽기 전용이고, 인자는 MCP `tools/list`, 답의 형식은 `docs/DATA-SCHEMA.md` 12~17장에 있다. 여기에는 순서와 해석만 적는다.

## MCP 서버 띄우기

```
repo-atlas mcp atlas-data.json --report report.json                                        # 데이터 하나
repo-atlas mcp atlas-data.json --delta delta.json --coverage cov.json --metrics met.json   # 사이드카와 함께
repo-atlas mcp --data base=base.json --data head=head.json                                 # 여러 스냅샷
repo-atlas mcp atlas-data.json --repo .                                                    # 답의 함수마다 파일 freshness
```

- 사이드카: `--delta`는 `repo-atlas update`가 만든 개인 작업 공간, `--coverage`는 `ingest-coverage`, `--metrics`는 `ingest-profile`과 `ingest-history`의 출력. 파일이 바뀌면 다음 호출부터 다시 읽음
- `--data NAME=PATH`를 되풀이하면 도구의 `snapshot` 인자로 슬롯을 고름(없으면 첫 슬롯). 사이드카와 `--repo`는 첫 슬롯에만 적용됨
- `--repo <폴더>`: 지금 체크아웃과 데이터의 `fileHashes`를 호출마다 비교해 함수마다 `freshness`(`unchanged`, `modified`, `unknown`)를 붙임. `modified`인 파일의 줄 번호와 호출은 소스로 다시 확인한다
- `atlas_tests_for` 행의 `source: "file_map"`(v0.9)은 커버리지 사이드카가 테스트를 그 함수의 파일에 짝지었을 뿐 실행했다는 증거가 아님(`counts.fileMap`). 테스트가 없으면 `atlas_tests_for`와 `atlas_impact`의 답에 `zeroTestsReason`이 붙음: `measured_zero`(쟀고 0회), `out_of_scope`(커버리지가 그 파일을 재지 않음), `unmapped`(기록을 함수에 맞추지 못함), `no_coverage`(테스트 정보는 있으나 닿은 기록이 없음), `none`(테스트 정보 없음)
- `atlas-harness run --agent claude|codex`가 붙이는 MCP 서버는 그 실행의 프로파일과 커버리지 사이드카를 `--metrics`, `--coverage`로 함께 읽음(v0.11.0)
- `build --no-code`로 만든 본문 없는 데이터도 그대로 됨. `atlas_symbol`의 시그니처와 `atlas_hotspots`의 지표는 저장된 값을 쓰고, 본문을 읽는 `atlas_smells`의 `loop_hot_op`과 `redundant_call`만 비어 있음

## 리팩터링 순서

1. 후보 선정: `atlas_hotspots`, `atlas_smells`. `atlas_smells`는 `kind`와 `scope_prefix`로 좁혀서 부른다. `kind`는 아홉 가지: `god_function`, `hub`, `module_cycle`, `duplicate`, `unreached`, `global_state`, `nested_loop`(루프 안에서 부른 함수가 또 루프를 돎), `loop_hot_op`(루프 안의 힙 할당·clone, 락, 블로킹 파일 I/O), `redundant_call`(같은 인자로 다시 부르거나 비싼 호출의 반환값을 버림. 부수 효과는 직접 확인)
2. 영향·계약·테스트 파악: `atlas_impact`(`target`, `change`)는 기본 `section: "summary"`의 `counts`와 `risk`를 먼저 보고, 필요한 `section`만 `nextOffset`을 따라 넘긴다. 함수 레코드는 `atlas_symbol`, 타입·필드·전역·매크로를 쓰는 함수는 `atlas_refs`(`access: "may_write"`는 주소를 넘겨 쓸 수도 있는 함수), 다시 돌릴 테스트는 `atlas_tests_for`. 여러 함수의 이웃은 `atlas_trace`의 `targets`로 한 번에(이웃마다 한 행, `direction`, `file_prefix`, `compact`), 두 함수 사이의 경로와 그 길의 분기 조건은 `atlas_path`
3. 코드 수정
4. 개인 작업 공간 반영(Rust, C/C++): `repo-atlas update <base.json> <repo> --out <delta.json>`. `--no-ir`은 기준을 만든 `build`와 같게 준다(기준이 `build --no-ir`이면 `update --no-ir`, 아니면 없이). 서버를 `mcp --delta <delta.json>`으로 띄워 두었으면 다음 호출부터 답에 반영되고, 답의 `snapshot.overlay.applied`로 확인한다
5. 전후 불변식 검증: CLI `repo-atlas diff-data <base.json> <head.json> --expect refactor`(위반이면 종료 코드 1), 또는 MCP `atlas_graph_diff`에 `expect: "refactor"`. 여러 슬롯 서버에서는 `baseSnapshot`, `headSnapshot`으로 두 슬롯을 비교한다
   - head 파일 없이 4의 delta로 바로 비교한다: `repo-atlas diff-data <base.json> --delta <delta.json> --expect refactor`(다른 기준으로 만든 delta면 종료 코드 2)

## 해석 규칙

상세 규칙은 MCP 서버가 `initialize` 답의 `instructions`로 준다. A/B 실측에서 효과가 확인된 세 가지만 적는다.

1. 호출자와 참조 목록은 언제나 **하한(lower bound)**이다. 빈 결과를 "쓰이지 않음"으로 단정하지 않는다
2. `conf: "inferred"`나 `via: "mono"`인 엣지를 직접 호출로 다루지 않는다. 직접 호출만 필요하면 `atlas_trace`, `atlas_path`, `atlas_impact`에 `direct_only: true`를 준다. `completeness: "lower_bound"`인 함수(`unresolvedCalls`, `indirectCalls`, `unindexedCalls` 중 0보다 큰 것이 있음)의 피호출자 목록은 일부다
3. `via: "macro:<name>"` 호출은 매크로 전개 안에 있어 텍스트 검색에 잡히지 않는다. 최종 답이나 편집 전에 핵심 지점만 한두 번 `grep`이나 소스로 교차 확인한다

## 성능 후보와 atlas-harness

```
repo-atlas ingest-profile atlas-data.json --input perf.folded --format folded -o metrics.json   # CPU: folded stacks
repo-atlas ingest-profile atlas-data.json --input perf.txt --format perf-script --root report_timing -o metrics.json   # perf script 출력, 커맨드 하나 아래만
repo-atlas ingest-profile atlas-data.json --input perf.txt --root cmd_a --root cmd_b -o metrics.json   # 루트 여러 개(v0.8)
repo-atlas ingest-profile atlas-data.json --input dhat-heap.json --format dhat -o metrics.json  # 할당: dhat-rs, Valgrind DHAT(3.16의 v1 포함)
repo-atlas ingest-coverage atlas-data.json --input cov.info --format lcov -o coverage.json      # 커버리지: auto|json|llvm-cov|lcov(v0.9)
atlas-harness triage atlas-data.json --mode perf --metrics metrics.json                         # 후보 큐(JSON)
atlas-harness run <repo> --mode struct --agent claude --atlas atlas-data.json                   # 후보마다 에이전트 실행
atlas-harness run <repo> --mode struct --agent claude --atlas atlas-data.json --resume          # 끊긴 실행 이어 가기
atlas-harness report <repo>                                                                     # 마지막 실행의 결과 표
```

- `ingest-profile`에는 `perf.data`가 아니라 `perf script -i perf.data`의 출력을 준다. 유효한 기록이 0건이면 종료 코드 2. `--root`는 호출 사슬이 있는 형식(`folded`, `perf script`, `firefox`, `dhat`)에만 쓴다
- `--root`는 여러 번 줄 수 있고, `--root-if-stacks`는 같은 뜻이되 콜스택이 없는 입력에서는 무시됨(v0.8). GCC 빌드의 `name[abi:cxx11](...)` 같은 심볼은 `[abi:...]` 꼬리표를 떼고 맞춤(v0.11.0)
- 지표의 `externalSelfPct`(v0.9)는 atlas에 없는 리프(표준 라이브러리 등)의 CPU 몫을 스택에서 가장 가까운 atlas 함수에 올린 값이고, `externalCallees`(v0.10, `folded`·`perf-script`)는 그 외부 심볼 상위 3개. `triage --brief`의 `evidence`와 에이전트 프롬프트에 `(via ...)`로 나옴
- DHAT 메모리 후보는 힙 피크에 살아 있는 양(`peakLivePct`)으로 먼저 고름. 피크 전에 모두 해제된 할당(churn)은 버리지 않고 그 뒤에 할당 비율 순으로 둠(v0.9)
- `triage --mode struct`는 `god_function`, `hub`, `duplicate` 스멜과 hotspot 상위, `--mode perf`는 프로파일 상위 함수와 `nested_loop`, `loop_hot_op`, `redundant_call` 스멜을 후보로 냄. `--brief`를 더하면 후보마다 근거와 가설, 부수 효과, 테스트가 붙음
- `run`은 후보마다 git worktree에서 에이전트를 돌리고 게이트를 통과한 변경만 커밋함. `--agent`는 `claude`, `codex`, `agy` 중 하나이고 `claude`와 `codex`에는 `repo-atlas mcp`가 자동으로 붙음. `--effort low|medium|high|xhigh|max`(v0.12.0)로 세 프리셋의 추론 강도를 지정할 수 있음. 다른 에이전트는 `--agent-cmd "<명령>"`(프롬프트를 표준 입력으로 받음)
- `report`는 `<repo>/.atlas-harness/log.jsonl`에서 후보별 결과를 Markdown 표로 냄

## 버전 2 하네스 (격리 실행)

Git worktree 대신 사본과 샌드박스에서 돌리는 `--config <v2.toml>` 실행이다. 설정 키와 산출물의 전체 설명은 `docs/P4-RSI-GUIDE.md`.

```
atlas-harness init <repo> --out <폴더>                                       # 시작용 atlas-rsi.toml과 tools/*.sh (v0.11.0)
atlas-harness plan <repo> --config atlas-rsi.toml --check-execution         # 쓰지 않고 설정, 샌드박스, 명령을 점검
atlas-harness run <repo> --config atlas-rsi.toml --baseline-only            # S0 빌드·테스트·측정까지만
atlas-harness run <repo> --config atlas-rsi.toml --agent claude --resume    # 이어서 최적화
atlas-harness status <state_root>                                           # 어디까지 갔는지 (읽기만 함)
```

- `init`: `<repo>`는 읽기만 함. CMake, GoogleTest, 기존 `compile_commands.json`과 PATH의 `bwrap`·`ninja`·`ccache`를 보고 `baseline = "prepared"` 설정과 `tools/{build,test,measure}.sh`(bwrap이 없으면 `sandbox.sh`도)를 `--out`(기본 `<repo>-rsi`)에 씀. 이미 있는 파일은 덮어쓰지 않고 `<repo>` 안의 `--out`은 거부함. `# TODO:`(`release_bin`, 워크로드, 스크립트)를 채운 뒤 `plan`으로 확인
- S0 단계 정지(v0.8): `--index-only`, `--build-only`, `--test-only`, `--benchmark-only`, `--baseline-only` 중 하나를 주고 다음 단계를 `--resume`으로 이어 감
- `plan`의 선택 인자(v0.8): `--atlas`와 `--cost-profile`(비용 추정), `--workload <이름>`, `--redact`(경로와 이름을 가림)
- 후보 좁히기(v0.8): `--workload <이름>`(그 학습 워크로드만. holdout은 항상 검사), `--seed <커맨드|함수>`와 `--seed-direction`·`--seed-depth`, `--include-prefix <경로>`. `[[workloads]]`마다 `weight`와 `objective`를 따로 줄 수 있음
- 다른 빌드의 atlas(v0.8): `--atlas-mode strict|partial|candidates-only`, 경로가 다르면 `--atlas-strip-prefix <앞부분>`
- 실행 사이의 기억(v0.8, v0.12.0): `state_root/rsi-memory.jsonl`에 시도 결과와 결정론적 diff 요약(`edit`, 최대 400자, holdout 기각은 제외)이 쌓여 다음 실행의 프롬프트와 큐 순서에 쓰임. `--memory <파일>`, `--no-memory`, `--retry-memory`(전에 실패한 후보를 뒤로 미루지 않음). v0.12.0부터 v2는 이전 라운드에서 소진된 후보를 동일 해시인 동안 큐에서 제외하고, `beam_width > 1` 단일 후보 토너먼트에서 arm별 전략을 회전함
- 진행 보기(v0.9): `run --progress-jsonl <파일>`은 진행 이벤트를 JSONL로 쓰고, `status [--run <ID>] [--format text|json]`은 남은 파일만 읽음. 둘 다 holdout을 드러내지 않음. v0.11.0부터 `agent.log`가 실행 중에 바로 쌓이고, 에이전트의 토큰과 비용이 `report.md`와 `status`에 나옴
- 설정 키:
  - `[workspace] new_files = "discard"`(v0.8): 에이전트가 만든 새 파일을 지우고 검증을 계속함(기본 `reject`). `prepared`와 `prepare`는 모든 깊이의 `.git`을 자동으로 건너뜀(v0.12.0)
  - `[execution] test_format = "exit-code"`(v0.8): 이름 있는 결과 없이 종료 코드만 봄(그 밖에 `json`, `junit`, `ctest`). GoogleTest JUnit의 `DISABLED_*`는 오류가 아니라 비활성으로 읽음(v0.11.0)
  - `[execution] compiler_cache_dir`(v0.10): 빌드 단계에만 쓰기로 열리는 `ccache` 폴더. `fast_test`(v0.10): 벤치마크 앞에서 깨진 후보를 걸러 내는 빠른 테스트(`{selected_tests_file}`, `{selected_tests_regex}`)
  - `[rsi] build_concurrency`(동시 빌드 상한), `carry_over_on_error`(실패한 편집과 오류를 다음 시도로 넘김, `max_attempts >= 2`), `reprofile_on_promote`(승격 직후 다시 프로파일) (v0.10)
  - `[execution] agent_timeout_seconds`(v0.11.0): 에이전트 단계만의 시간 제한. 없으면 `command_timeout_seconds`
  - `[rsi] max_cost_usd`(v0.11.0)·`max_tokens`(v0.12.0, cache read 포함 총 토큰): 상한에 도달하면 새 배치를 시작하지 않음(이미 검증된 승리는 승격). `max_cost_usd`는 `codex`·`agy`에서, `max_tokens`는 `agy`에서 시작 시 거부. 두 상한은 지문에서 제외되어 예산 종료 뒤 상한을 올려 `--resume`으로 이어 실행 가능(v0.12.0)

## 오프라인 HTML 지도

```
repo-atlas build <repo> --out atlas-data.json --report report.json   # 색인
repo-atlas validate atlas-data.json                                  # 검사. 오류가 있으면 종료 코드 1
repo-atlas pack atlas-data.json --out repo-atlas.html                # 네트워크 없이 열리는 HTML 한 파일
repo-atlas tui atlas-data.json                                       # 터미널에서 보기
```

## 큰 C/C++ 저장소

```
repo-atlas build <repo> --compile-commands full.json --cache-errors --max-rss 24G --out atlas-data.json --report report.json
repo-atlas cdb slice atlas-data.json --command report_timing --cdb full.json --report report.json --out sub.json   # 커맨드 하나의 번역 단위만
repo-atlas cdb units <repo> --compile-commands full.json             # build가 고를 번역 단위(JSON 배열)
repo-atlas gate atlas-data.json --report report.json --prev-report prev.json --max-new-unit-errors 0 --max-new-failed-units 0   # 새로 생긴 오류만 차단
repo-atlas migrate --atlas old.json --report old-report.json --out new.json   # 0.5.3 이하 데이터에 compileConfig.units 채우기
atlas-harness prepare <repo> --config v2.toml --out <사본> --dry-run          # 외부 링크를 사본으로 바꾼 작업공간. 분류와 차단 사유만 보기
repo-atlas build <repo> --compile-commands full.json --estimate --cost-profile-out cost.json      # 파싱 없이 번역 단위 수와 예상 비용
repo-atlas build <repo> --compile-commands full.json --cache-dir <공유 캐시> --pch-warm           # 영구 PCH만 먼저 만듦
repo-atlas build <repo> --compile-commands full.json --cache-dir <공유 캐시> --shard 0/4          # 조각 하나만 캐시에 채움
repo-atlas cdb generate <repo> --log make.log --out compile_commands.json    # make -n 출력에서 CDB 만들기
repo-atlas cdb audit compile_commands.json --dir <repo> --semantic            # 경로·중복·표준 점검, 설정마다 파싱해 확인
repo-atlas cache stats                                                        # 그 밖에 verify [--deep], inspect, prune [--dry-run]
```

- `--cache-errors`(`build`만): `#include` 누락·파싱 실패 번역 단위도 캐시함. `--max-rss`(`build`, `update`): 메모리 소프트 상한(Linux만)
- 나눠 색인하기(v0.7): 같은 `compile_commands.json`과 공용 `--cache-dir`로 `--shard 0/N`…`(N-1)/N`을 병렬로 돌려 캐시를 채우고 마지막 `build`가 모음. `--shard-by mod|group|cost|block`의 `cost`와 `block`은 `--cost-profile <파일>`이 필요함. `--shard-by block --shard-gather-out <파일>`로 조각마다 부분 결과를 남기면 `--merge-shards <파일|폴더>…`가 단일 빌드와 같은 데이터로 합침. `--shard-queue <공유 폴더>`는 워커들이 비용이 큰 번역 단위부터 가져가는 동적 큐
- `--pch-warm`은 번역 단위를 파싱하지 않고 영구 PCH만 `<cache-dir>-pch`에 만들어 뒤의 `--shard` 빌드가 그대로 씀. `--fast-pch`(`atlas.toml`의 `[cpp] fast_pch = true`)는 공통 헤더 클러스터 PCH로 콜드 색인을 줄임
- `--bin-cache`(v0.7)는 빌드 직후 바이너리 캐시(`ABIN`)를 사용자 캐시 폴더에 씀. `mcp`, `triage`, `gate`, `cdb slice`, `diff-data`, `update`는 원본의 SHA-256이 맞으면 알아서 읽고, `--no-bin-cache`는 읽지도 쓰지도 않음
- `cache`(C/C++ 파싱 캐시): `prune`(v0.8)은 더는 읽지 않는 항목을 지우고, `stats`, `verify [--deep]`(깨진 항목이 있으면 종료 코드 1), `inspect <repo> --compile-commands <파일>`(번역 단위마다 캐시가 맞지 않는 까닭)은 읽기만 함(v0.9). `build --progress-jsonl <파일>`(v0.9)은 빌드 진행을 JSONL로 씀
- `cdb audit --semantic`(v0.9)은 나뉜 `-D`, 남은 따옴표, 언어와 표준의 어긋남 같은 함정을 찾고 설정마다 번역 단위 몇 개를 파싱해 확인함
- 오류를 모두 보려면 `build`나 `update`에 `--diagnostics-out diag.jsonl`(보고서의 `errors`는 처음 20건). 전부터 실패하던 번역 단위가 있으면 `update`에 `--base-report <기준 빌드 보고서>`를 준다
- 버전 2 하네스는 실행 전에 `atlas-harness plan <repo> --config v2.toml --full --check-execution`으로 명령과 `#!` 인터프리터가 샌드박스 안에서 열리는지 본다. 0.5.3 이하 atlas는 `run --atlas old.json --atlas-report old-report.json`으로 쓴다
- `cdb slice`는 `--report`가 있어야 닿은 헤더를 포함하는 번역 단위까지 넣는다. `--depth <N>`으로 깊이를, `--include-files <목록 파일>`로 추가 파일을 정한다
- 사내 등록 함수로 만든 커맨드가 안 보이면 저장소의 `atlas.toml`에 적고 다시 `build`한다. 인자 위치는 0부터이고 멤버 호출의 `this`는 세지 않는다

```toml
[[cpp.command_registrars]]
function = "*_register_command"   # *는 임의의 문자열, ::가 있으면 한정 이름과 비교. 먼저 맞은 항목을 씀
name_arg = 0
handler_arg = 1
```

- `build`가 `비리터럴 등록/참조 N건`을 알리면 이름 인자가 리터럴이 아닌 등록이 빠진 것이다. 람다, `std::bind`, 함수 포인터 변수, 색인하지 않은 함수가 핸들러이거나 인자 위치가 틀린 등록은 알림 없이 빠진다
