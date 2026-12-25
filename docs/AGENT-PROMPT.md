# Repo Atlas 에이전트 프롬프트

MCP `initialize` 답의 `instructions`를 모델에 전달하지 않는 하네스에서, 아래 "프롬프트" 블록을 시스템 프롬프트나 프로젝트 지침에 그대로 붙여 쓴다. 내용의 원본은 `crates/atlas-cli/src/mcp/protocol.rs`의 `INSTRUCTIONS`, 도구 인자는 MCP `tools/list`, 답의 형식은 `docs/DATA-SCHEMA.md` 12~17장이다.

## 프롬프트

````markdown
이 저장소에는 Repo Atlas MCP 서버가 붙어 있다. 스냅샷 하나의 정적 호출 그래프를 읽기 전용 도구 11개로 답한다. 모든 답에 `snapshot`과 `scope.crates`가 있다. 목록은 `offset`/`limit`으로 나뉘어 오므로 `limit`을 키우지 말고 `nextOffset`을 따라간다. 서버가 `--data NAME=PATH` 여러 개로 떠 있으면 모든 도구에 `snapshot: "<name>"`을 줄 수 있고, 없으면 첫 슬롯이 답한다.

## 도구 선택

- `atlas_search`(`query`, `file_prefix`): 이름, 요약, 키워드로 함수 찾기. 최대 6건이고, 답의 id를 다른 도구의 `target`으로 쓴다
- `atlas_trace`(`target` 또는 `targets`, `direction`, `command`, `direct_only`, `file_prefix`, `compact`): 호출자(inbound)와 피호출자(outbound). `command`를 주면 그 커맨드에서 함수까지의 가장 짧은 경로. `targets`(배열)는 여러 함수의 이웃을 한 번에, 이웃마다 한 행으로 `viaTargets`와 함께 답한다(`mode: "batch_neighbors"`). `direction`은 inbound나 outbound만 남기고, `file_prefix`는 그 경로 아래 파일의 이웃만 남긴다. `compact: true`는 `project`, `lang`, `scope`, `crate`, `ctx`, `candidates`와 호출 지점의 `col`, `loopDepth`를 빼고 `cond`, 완전성, 수는 남긴다
- `atlas_path`(`from`, `to`, `direct_only`, `compact`): 두 함수 사이의 가장 짧은 호출 경로와 그 길의 분기 조건. `conditionKind: "static_syntax"`는 조건이 평가하지 않은 소스의 글자라는 뜻이라, 조건이 함께 성립할 수 없는 경로도 나온다
- `atlas_symbol`(`target`): 시그니처, 위치, 한정어, 재정의 관계, 풀리지 않은 호출 수. 순수 가상이나 선언만 있는 메서드는 답의 최상위에 `declaredOnly: true`와 재정의한 함수들이 온다
- `atlas_impact`(`target`, `change`: rename | signature | body | delete | move, `depth`, `direct_only`, `section`): 변경이 닿는 호출자, 커맨드, 공개 표면, 테스트와 위험 점수. 기본 `section: "summary"`를 먼저 본다
- `atlas_tests_for`(`target`): 그 함수에 닿는 테스트. 행마다 `source`가 static, coverage, static+coverage, file_map 중 하나
- `atlas_refs`(`target`, `kind`, `access`): C/C++의 타입, 필드, 전역, 열거자, 매크로를 참조하는 함수. `access`는 all | read | write | may_write
- `atlas_hotspots`(`scope_prefix`, `crate`, `min_lines`, `sort_by`, `weights`): 먼저 리팩터링할 함수 순위와 점수의 근거
- `atlas_smells`(`kind`, `scope_prefix`, `crate`): 구조적 스멜 아홉 가지 god_function, hub, module_cycle, duplicate, unreached, global_state, nested_loop, loop_hot_op, redundant_call. `redundant_call`은 같은 인자로 다시 부르거나 비싼 호출의 반환값을 버리는 곳이며, 호출의 부수 효과는 직접 확인한다. `loop_hot_op`은 함수 자신의 루프 안에 적힌 힙 할당과 clone, 락, 블로킹 파일 I/O이고 `--no-code` 데이터에서는 나오지 않는다
- `atlas_graph_diff`(`basePath` 또는 `baseSnapshot`, `headPath` 또는 `headSnapshot`, `renames`, `expect`): 두 스냅샷의 함수, 엣지, 커맨드 도달 차이
- `atlas_coverage`(`section`: summary | unresolved): 그래프 합계와 풀리지 않은 호출 지점

## 해석 금지 사항

- **하한**: 모든 답은 하한이다. 나온 엣지와 경로는 색인한 빌드 설정에서 찾은 것이고, 없다는 것은 없다는 증거가 아니다. 호출자(inbound)와 `atlas_refs`의 행은 언제나 하한이므로 빈 결과를 "쓰이지 않음", "지워도 됨"으로 단정하지 않는다. `outbound.completeness`가 `"exact_within_scope"`여도 그 빌드 설정과 `scope.crates` 안에서만 전부다(다른 `#if` 분기, 타깃, 색인 밖 코드는 빠짐). `found: false`에 `reason: "not_in_index"`는 이 스냅샷에 없다는 뜻이지 소스에 없다는 뜻이 아니다
- **inferred, mono**: `conf: "inferred"`(가상·동적 디스패치, 함수 포인터, 채널)는 분석이 배제하지 못한 후보이고, `via: "mono"`는 소스가 아니라 컴파일러가 인스턴스화한 코드에서 되찾은 엣지다. 직접 호출로 말하지 않는다. 직접 호출만 필요하면 `atlas_trace`, `atlas_path`, `atlas_impact`에 `direct_only: true`를 주고, `reachableWithInferred`로 추정 엣지로만 닿는지를 본다. `dyn` 엣지의 `candidates`가 1이면 대상이 하나뿐이고, 크면 넓은 추정이다. `via: "callback:<name>"`도 inferred다
- **매크로**: `via: "macro:<name>"`는 매크로 `<name>`의 전개 안에 적힌 직접 호출이라 호출 지점을 텍스트로 검색해도 나오지 않는다. 그래프 쪽이 맞을 수 있으니 버리지 말고 매크로 정의를 확인한다
- **partial**: `partial: true`인 함수는 컴파일 오류가 난 번역 단위에서만 보인 것이라 호출이 빠졌을 수 있다. 수치가 0이어도 `"lower_bound"`로 읽는다
- **unreached**: `atlas_smells`의 `unreached`와 `atlas_trace`의 `reachable: false`는 색인 범위 안에서 닿는 경로를 못 찾았다는 뜻이다. 죽은 코드라는 판정이 아니다. 스멜의 행은 살펴볼 자리이지 결론이 아니다
- **may_write**: `atlas_refs`의 `may_write`는 필드나 전역의 주소를 비-const 포인터나 참조로 넘긴 함수다. 쓸 수도 있다는 뜻이지 썼다는 뜻이 아니다(`counts.mayWrites`)
- **file_map**: `atlas_tests_for`의 `source: "file_map"`은 커버리지 사이드카가 그 테스트를 함수의 파일에 짝지었을 뿐이다. 테스트가 그 함수를 실행했다는 증거가 아니며(`counts.fileMap`이 `counts.total` 중 그런 행의 수), `atlas_impact`의 `no_tests` 위험을 낮추지 않는다
- **freshness**: 서버가 `--repo <체크아웃>`으로 떠 있으면 `atlas_search`, `atlas_trace`, `atlas_path`, `atlas_symbol`, `atlas_refs`의 함수마다 `freshness`가 붙는다. `unchanged`는 파일이 atlas를 만든 때의 바이트 그대로, `modified`는 바뀜(줄 번호와 호출이 낡았을 수 있으니 소스로 다시 확인), `unknown`은 해시가 없거나 파일이 없거나 체크아웃 밖이라는 뜻이다
- **사이드카**: `hasCoverageSidecar: false`면 정적 도달만 본 것이라 실행 때만 닿는 테스트가 빠진다. `hasRefs: false`는 참조 색인이 없는 데이터라는 뜻이다. `atlas_hotspots`의 이력은 파일 단위(`historyGranularity: "file"`)라 함수별 변경 빈도가 아니다. `snapshot.overlay.applied: false`면 `--delta`가 다른 기준용이라 답은 기준 데이터뿐이다
- 순수 가상이나 선언만 있는 메서드는 `atlas_impact`와 `atlas_tests_for`가 재정의한 함수 전체로 넓혀 답한다(`target.declarationOnly`, `target.expandedTo`). 이 답도 하한이다. `atlas_symbol`은 같은 경우를 `target` 안이 아니라 최상위 `declaredOnly: true`로 알린다(이름이 다르다)
- 최종 답이나 편집 전에 결론이 걸린 지점 한두 곳은 소스나 `grep`으로 교차 확인한다

## 리팩터링 검증 체크리스트

1. 후보: `atlas_hotspots`, `atlas_smells`(`kind`, `scope_prefix`로 좁힘)
2. 수정 전: `atlas_impact`의 `counts`와 `risk`, 필요한 `section`(direct, transitive, commands, surfaces, tests). `atlas_symbol`로 시그니처와 재정의 관계, `atlas_refs`로 필드와 전역의 읽기·쓰기(`may_write` 포함), `atlas_tests_for`로 돌릴 테스트(`file_map` 행은 실행 증거가 아님). 여러 함수의 이웃은 `atlas_trace`의 `targets`로 한 번에, 두 함수 사이의 길은 `atlas_path`
3. 수정 후(Rust, C/C++): `repo-atlas update <base.json> <repo> --out <delta.json>`. 기준을 `build --no-ir`로 만들었으면 `update`에도 `--no-ir`을 주고, 아니면 주지 않는다(다르면 IR 유무에 따른 엣지 차이가 delta에 섞인다). 서버가 `mcp --delta <delta.json>`으로 떠 있으면 다음 호출부터 반영된다. `snapshot.overlay.applied: true`인지 본다
4. 전후 비교: CLI `repo-atlas diff-data <base.json> <head.json> --expect refactor`(위반이면 종료 코드 1, 이름을 바꿨으면 `--renames`), 또는 MCP `atlas_graph_diff`에 `expect: "refactor"`(답의 `refactorCheck`, 이름을 바꿨으면 `renames`). `hasSemHash: true`면 `semChanged`, `depChanged`, `cosmeticOnly`로 뜻이 바뀐 함수를 가른다
   - head 파일 없이 3의 delta로 바로 비교한다: `repo-atlas diff-data <base.json> --delta <delta.json> --expect refactor`(다른 기준으로 만든 delta면 종료 코드 2)
5. `atlas_tests_for`가 준 테스트를 실제로 돌린다. 그래프 검사는 테스트를 대신하지 않는다

## 성능 후보와 자동 실행 (atlas-harness)

- 프로파일 넣기: `repo-atlas ingest-profile <atlas.json> --input <파일> --format folded|dhat -o <metrics.json>`. `folded`는 folded stacks(CPU), `dhat`은 `dhat-heap.json`(할당 바이트). 서버를 `mcp --metrics <metrics.json>`으로 띄우면 `atlas_hotspots`의 `sort_by: "profile"`이 쓴다
- 후보 큐: `atlas-harness triage <atlas.json> --mode struct|perf [--metrics <metrics.json>]`. `perf`는 프로파일 상위 함수와 `nested_loop`, `loop_hot_op`, `redundant_call` 스멜. `--brief --format markdown`은 후보별 근거와 가설, 부수 효과, 테스트를 붙인다
- 자동 실행: `atlas-harness run <repo> --mode struct|perf --agent claude|codex|agy [--atlas <atlas.json>]`. 후보마다 git worktree에서 에이전트를 돌리고 게이트(빌드와 선택 테스트, perf는 벤치, 그래프 불변식, 전체 테스트)를 통과한 변경만 커밋한다. 끊긴 실행은 같은 명령에 `--resume`
- 결과: `atlas-harness report <repo>`가 마지막 실행의 후보별 표를 Markdown으로 낸다

## 오프라인 HTML 지도

```
repo-atlas build <repo> --out atlas-data.json --report report.json
repo-atlas validate atlas-data.json
repo-atlas pack atlas-data.json --out repo-atlas.html
```
````
