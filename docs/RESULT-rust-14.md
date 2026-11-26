# Rust 전환 14단계 결과: 분기 값 따라가기, clap 빌더 이름, MCP 어댑터 넓히기, 큰 커맨드 목록

계획: `docs/PLAN-rust-14.md`. 측정은 2026-11-26, 이 저장소의 개발 VM(8코어, 31GB)에서 함.

## 진행

- 네 묶음을 stackbite Seat의 Claude 작업자 넷이 각자 git worktree(시작 커밋 `e879f81`)에서 나란히 진행함. 끝 보고는 14-1 12:05, 14-2 12:15, 14-3 12:20, 14-4 12:45(UTC)
- 권장한 차례(14-1, 14-2, 14-3, 14-4)로 main에 옮김(cherry-pick). 충돌은 README의 고정 사례 표 하나(14-2의 `extract-builder` 줄과 14-3의 `extract-mcp` 줄을 모두 둠). 코드 충돌은 없음. 14-3은 `arm_handler_shared`를 그대로 불러 14-1의 규칙을 따름
- 넷이 한꺼번에 빌드하고 색인하던 때 부하 평균이 27까지 오름. 남은 디스크가 11GB까지 줄어, 13단계의 끝난 작업 폴더를 지움
- 합친 뒤 고친 것 하나(아래)

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 14-1 분기 값의 `let` 따라가기 | 고정 사례, atlassian 인라인 44개 분류, 빈틈은 맞는 핸들러, 다른 커맨드 그대로, uv, qdrant, 감시 | 지킴. 44개 중 규칙의 빈틈 8개(모두 MCP), 그 자리에 쓴 코드 36개(MCP 16, CLI 20). 8개 모두 클라이언트 메서드가 핸들러가 되고 36개는 인라인으로 남음. 전 커맨드 145개의 핸들러와 등록 위치 그대로 |
| 14-2 clap 빌더의 중첩 이름 | 고정 사례, 빌더를 쓰는 감시 대상과 uv 그대로, 실제 저장소 대조 | 지킴. `fixtures/extract-builder`. 감시 넷 중 빌더를 쓰는 것은 mdBook 하나이고 데이터가 바이트 단위로 같음. rust-lang/rustup 1.26.0(`5af9b94`, 2023-04-05)의 말단 커맨드 34개 중 찾음이 1에서 34 |
| 14-3 MCP 어댑터 넓히기 | 실제 저장소의 `tools/list`와 누락 0, 고정 사례, MCP 없는 저장소 그대로, atlassian 37개 | 지킴. 공개 저장소 셋(손으로 만든 rmcp 라우트, `with_async_tool`, serde tag enum 서버)의 도구 25개를 모두 찾음(전 9). uv, qdrant, mdBook, 감시 넷 그대로 |
| 14-4 큰 커맨드 목록의 터미널과 데스크톱 | 잰 수치와 부하, 웹과 같은 그룹, 고쳤다면 검사와 화면 비교 | 지킴. 터미널은 모든 키가 6.3ms 안. 데스크톱 첫 화면 1,267~1,348ms. 커맨드 클릭이 100ms를 넘던 원인(지도 크기를 한 클릭에 4~5번 다시 읽음)을 고쳐 JS 가운데 값 79~85ms에서 63ms. 그래프 지도 보기의 클릭은 고친 뒤에도 대부분 100ms를 넘음(남은 것) |

## 합친 뒤 고친 것: 경유 이름이 없는 간접 엣지

14-4가 찾아 둔 것. `spawn` 엣지에는 `via`가 없어 `View::kinship`이 빈 이름을 넣었고, 웹과 터미널의 촌수 목록에 "간접 · " 뒤가 비거나 ", AuditEvent 채널"처럼 보였음. 웹의 경로 줄에서도 그 엣지의 화살표 자리가 비었음.

- `crates/atlas-engine/src/view.rs`: `via`가 없으면 엣지 종류의 이름. `chan`은 "채널", `spawn`은 "별도 태스크", `net`은 "네트워크"(터미널 도움말이 간접을 설명하는 말과 같음)
- `viewer/src/app/panels.tsx`: 경로 줄의 간접 엣지에 `via`가 없으면 `⇢`(터미널과 같음). `scripts/build-viewer.sh`로 다시 만듦(`atlas.wasm` 1,712,456바이트)
- 정답 파일: `extract-mini`, `extract-svc`의 `snapshots.json`에서 16줄이 바뀜. 모두 `""`이 `"별도 태스크"`가 된 것
- 터미널 화면 파일: `extract-mini/tree.txt` 3줄. "간접" 뒤의 빈 이름 자리에 "별도 태스크"가 들어간 것
- 웹 화면 비교: strata, synth-small, statechart-strata는 다른 항목 0. extract-mini 171개 중 31개, extract-svc 220개 중 87개가 다름. 다른 항목에서 "별도 태스크"와 `⇢`를 지우고 공백을 무시하면 118개 모두 11단계 기준과 같음(스크립트로 확인). 다음 비교 기준으로 `base14-*.json`을 작업 폴더에 둠

## atlassian 전과 후

같은 SCIP(v0.8.7)으로 13단계 끝 main(전)과 14단계를 합친 main(후)을 돌림.

| 항목 | 전 | 후 |
|---|---|---|
| 커맨드 | 145 | 153 |
| MCP 커맨드 | 13 | 21 |
| 인라인 줄 | 45 | 37(CLI 20, MCP 16, TIMER 1) |
| 전 커맨드의 핸들러와 등록 위치 | | 145개 모두 같음 |
| 말단 122개 이름 | 122 | 122 |
| MCP 도구 37개 중 찾음 | 37 | 37 |

새로 커맨드가 된 MCP 도구 8개(`create_jira_issue`, `transition_jira_issue`, `assign_jira_issue`, `delete_jira_issue`, `create_confluence_page`, `remove_confluence_label`, `delete_confluence_page`, `download_attachment`)의 핸들러는 모두 `AtlassianClient`의 같은 이름 메서드(`transition_issue`, `create_page` 등).

화면: 합친 main으로 만든 페이지(1,854,505바이트)를 Chromium headless로 세 번 열어 커맨드 목록까지 1,225, 1,213, 1,212ms(부하 평균 2.6). 버튼 153개, `MCP` 그룹 21개, 콘솔 오류 0, 바깥 요청 0.

## 합친 뒤 확인

- `scripts/check.sh` PASS, `scripts/check-desktop.sh` PASS(네 묶음과 합친 뒤 고친 것을 모두 넣은 main)
- 실제 저장소 감시: 네 저장소 모두 기준 안(종료 0), 바뀐 항목 0, 진입점 놓침 0. 기준과 정답 목록은 고치지 않음
- uv: 정답 90 중 90, 핸들러 다름 0. qdrant: 정답 224 중 224, 핸들러 다름 0. uv, qdrant, mdBook의 데이터가 13단계 끝 main의 것과 바이트 단위로 같음
- 웹 화면: 위 "합친 뒤 고친 것"의 차이뿐
- 잠금 파일: 루트 146개 모두 2026-11-11 이전 판이고 바뀌지 않음. 새 고정 사례 `extract-builder`는 바깥 crate 0개
- 한국어 문서: `slop_scan.py --info` WARN 0

## 남은 것

- 데스크톱의 그래프 지도 보기에서 커맨드 클릭은 대부분 100ms를 넘음(atlassian 가운데 값 135~151ms). 남은 시간은 WebKit의 배치와 그리기, JS 60~70ms. 56k 데이터에서는 데스크톱 350~363ms, Chromium 267ms이고 대부분 wasm 지도 배치와 canvas(이번에 처음 잰 값)
- clap 빌더: 상수로 적은 이름, `clap_app!`와 YAML, 매크로가 만든 분기, `.bin_name`은 읽지 않음. 다른 함수로 넘겨 나누는 분기는 합성 고정 사례로만 확인
- MCP: 데이터나 상수로 이름을 정하는 라우트, `HashMap`으로 찾는 서버는 못 찾음(뒤의 것은 `atlas.toml`의 `[[commands]]`로 적을 몫)
- rustup처럼 핸들러를 감싸는 함수(`handle_epipe`)가 핸들러로 잡힘

## 14단계 14-1 결과: 분기 값의 `let` 따라가기

계획: `docs/PLAN-rust-14.md`의 14-1. 작업 폴더는 worktree `wt14-1`(브랜치 `s14-1`, 시작 커밋 `e879f81`). 측정은 2026-11-26 11:42부터 12:04(UTC)까지 개발 VM(8코어, 메모리 31GB)에서 했고, 다른 묶음 셋이 같은 VM에서 빌드하던 때다(12:04의 `uptime` 1분 값 6.1, 15분 값 11.3). 비교의 "전"은 시작 커밋을 따로 꺼낸 worktree에서 release로 빌드한 실행 파일이고, "후"는 이 묶음의 release 실행 파일이다. 실제 저장소는 모두 주어진 SCIP을 그대로 썼다. `<scratch>`는 이 세션의 scratchpad 폴더이고 이 묶음의 파일은 `<scratch>/w14-1`에 있다. atlassian의 정답 목록과 데이터는 이 저장소에 넣지 않는다.

### 기준

| 기준 | 결과 |
|---|---|
| 고정 사례 정답과 같음 | 지킴. `fixtures/extract-arms`에 분기 8개를 더함. 있던 14개의 답은 그대로 |
| atlassian MCP 인라인 24개와 CLI 인라인 20개를 하나씩 나눔 | 나눔(아래 표). 규칙의 빈틈 8개(모두 MCP), 그 자리에 쓴 코드 36개(MCP 16, CLI 20) |
| 빈틈은 맞는 핸들러가 됨 | 지킴. 8개 모두 도구가 맡기는 클라이언트 메서드가 핸들러. 그 자리에 쓴 36개는 모두 인라인으로 남음. 예외 없음 |
| 다른 커맨드는 그대로 | 지킴. atlassian의 전 커맨드 145개는 핸들러와 등록 위치가 모두 같음 |
| uv 90, qdrant 224, 감시 넷 | 지킴. uv 90/90, qdrant 224/224, mdBook 데이터는 바이트 단위로 같음. 감시 넷 모두 기준 안(종료 0). 기준과 정답 목록은 고치지 않음 |

### 바꾼 것

- `crates/atlas-extract/src/syntax.rs`: `ArmStmt`에 두 사실을 더함
  - `shows`: `let`의 값이 다른 이름을 보여 주기만 함. 매크로(`json!`, `format!`)이거나 이름에서 시작하는 메서드 사슬(`moved.as_deref().unwrap_or(…)`)
  - `returns`: 문장 안에서 `Err(…)`가 아닌 값으로 함수를 끝내는 `return`이 있음. 클로저와 `async` 블록 안은 보지 않음
  - 호출이 아닌 문장의 `heads`: `let x = match <호출> { … }`의 `match`가 기대는 호출과, 문장 `if let Err(e) = <호출> { … }`의 호출. 마지막 식에는 쓰지 않음
- `crates/atlas-extract/src/adapters.rs`: `block_handler`의 1단계와, 1단계에서 넘어갈 때의 2, 3단계를 고치고 `value_flow`를 더함. `shared_calls`와 `arm_handler_shared`, clap 이름 짓기는 고치지 않음
  1. 마지막 식이 저장소 함수를 부르면 그 함수(전과 같음). 마지막 식 안에서 부르는 함수 중 공통 단계는 세지 않음(`json!({"page": if compact { d.write_output() } else { d.output(false) }})`처럼 여러 분기가 함께 쓰는 서식 함수)
  2. 그 밖에는 마지막 식이 쓰는 이름에서 `let`을 거슬러 감. `let`의 함수가 공통 단계가 아니면 후보, 공통 단계이면 멈춤, 함수가 없고 `shows`이면 그 `let`이 쓰는 이름을 다시 따라감. 함수가 없는데 안에서 공통 단계가 아닌 저장소 함수를 부르는 `let`(`let page = if offline { … } else { … }`)에 닿으면 인라인
  3. 후보가 다른 후보의 결과를 인자로 받으면 그 결과를 다듬는 것이라 뺌. 남은 후보가 한 함수이면 그것, 여럿이면 전처럼 패턴이 묶은 이름을 받는 하나, 못 고르면 인라인
  4. 따라간 `let`이 모두 공통 단계이거나 값을 그 자리에서 만들면 값을 버리는 문장(2단계)을 봄. 거기서도 못 고르면 인라인이고 3단계(`let`만 보기)는 보지 않음. 전에는 이 경우 바로 인라인이었음
  5. 1이나 4로 고른 핸들러라도, 다른 문장이 `returns`이고 공통 단계가 아닌 저장소 함수를 부르면(`if dry_run { …preview…; return Ok(…); }`, `if offline { …; return Ok(…); }`) 분기가 두 결과 중에서 고르는 것이라 인라인
- `fixtures/extract-arms`: 분기 8개(`transition`, `create`, `assign`, `delete`, `download`, `edit`, `get`, `report`)와 그 클라이언트 메서드, `config::normalize`. `index.scip`는 `cargo run -p atlas-extract --example arms-index`로 다시 만듦(rust-analyzer 1.99.1)
- `crates/atlas-extract/tests/arms.rs`: 새 분기 8개의 정답
- `docs/BUILD-GUIDE.md` 2.2: 핸들러 규칙의 1, 2단계와 일찍 돌려주는 문장의 규칙

### 고정 사례 전과 후

같은 고정 사례(새 `index.scip`)를 시작 커밋의 코드(전)와 이 묶음의 코드(후)로 돌린 `tests/arms.rs`의 결과. 있던 14개는 전과 후가 같음.

| 분기 | 본뜬 꼴 | 전 | 후 |
|---|---|---|---|
| `transition` | 호출 결과를 `let` 두 줄로 보여 줌 | 인라인 | `Client::transition` |
| `create` | `let made = match client.create(…) { … }` | 인라인 | `Client::create` |
| `assign` | 값은 그 자리에서 만들고 일은 `if let Err(e) = client.assign(…)` | 인라인 | `Client::assign` |
| `delete` | 값이 공통 단계의 `let`만 씀, 일은 값을 버리는 호출 | 인라인 | `Client::delete` |
| `download` | 받은 결과를 `config::normalize`로 다듬음 | 인라인 | `Client::download` |
| `edit` | 미리보기를 일찍 돌려줌 | 인라인 | 인라인 |
| `get` | 값이 캐시와 서비스 중 고르는 `if`에서 옴 | 인라인 | 인라인 |
| `report` | 서로 다른 호출 둘이 값에 들어감 | 인라인 | 인라인 |

### atlassian 인라인 44개 분류

`<scratch>/w13-int/atl2.report.json`의 `adapters.inlineHandlers` 중 MCP 24개와 CLI 20개(같은 분기 10개가 커맨드 줄 `atlassian`과 `confluence`에 하나씩)를 `src/mcp.rs`, `src/cli.rs`, `src/shell_alias.rs`의 분기 코드를 읽고 나눔. 가는 규칙의 빈틈(한 호출이 일을 함), 나는 그 자리에 쓴 코드(분기가 호출 중에서 고르거나, 같은 무게의 호출 여럿을 부르거나, 일을 직접 씀). `TIMER` 하나는 대상이 아님.

| MCP 도구 | 분류 | 이유 | 후 |
|---|---|---|---|
| `list_sites` | 나 | 설정의 사이트와 캐시의 사이트를 두 반복으로 모으며 캐시 호출 여럿 | 인라인 |
| `list_projects` | 나 | 캐시를 읽을지 API로 다시 받을지 분기가 고름 | 인라인 |
| `list_boards` | 나 | `list_projects`와 같은 꼴 | 인라인 |
| `list_sprints` | 나 | 오프라인이면 캐시, 아니면 API | 인라인 |
| `get_board_issues` | 나 | 오프라인이면 캐시, 아니면 API | 인라인 |
| `search_jira_issues` | 나 | 오프라인 갈래가 캐시 검색 결과를 일찍 돌려주고, 온라인 갈래는 JQL을 만들어 검색 | 인라인 |
| `get_jira_issue` | 나 | 오프라인 갈래가 캐시 값을 일찍 돌려줌 | 인라인 |
| `create_jira_issue` | 가 | 이슈 만들기 호출 하나(실패하면 담당자를 다시 찾아 같은 호출) | `create_issue` |
| `update_jira_issue` | 나 | `dry_run`이면 미리보기 API 결과를 일찍 돌려주고, 아니면 고치기 API | 인라인 |
| `transition_jira_issue` | 가 | 상태 바꾸기 호출의 결과를 `let` 두 줄로 보여 줌 | `transition_issue` |
| `assign_jira_issue` | 가 | 담당자 지정 호출 하나(`if let Err`로 실패를 다룸) | `assign_issue` |
| `delete_jira_issue` | 가 | 삭제 호출 하나, 뒤는 캐시 지우기 | `delete_issue` |
| `list_confluence_spaces` | 나 | `list_projects`와 같은 꼴 | 인라인 |
| `list_space_pages` | 나 | 오프라인이면 캐시, 아니면 API | 인라인 |
| `list_child_pages` | 나 | 오프라인이면 캐시, 아니면 API | 인라인 |
| `get_confluence_page` | 나 | 오프라인 갈래가 캐시 값을 일찍 돌려줌 | 인라인 |
| `create_confluence_page` | 가 | 페이지 만들기 호출 하나 | `create_page` |
| `update_confluence_page` | 나 | `dry_run`이면 미리보기 API 결과를 일찍 돌려주고, 아니면 고치기 API | 인라인 |
| `search_confluence_pages` | 나 | 원격(CQL)과 로컬 검색 중 고름 | 인라인 |
| `remove_confluence_label` | 가 | 라벨 지우기 호출 하나 | `remove_page_label` |
| `delete_confluence_page` | 가 | 삭제 호출 하나, 뒤는 캐시 지우기 | `delete_page` |
| `search_all` | 나 | 로컬과 원격 중 고르고, 원격은 Jira와 Confluence 검색을 함께 돌려 합침 | 인라인 |
| `sync_workspace` | 나 | 사이트가 여럿이면 여러 사이트 동기화 결과를 일찍 돌려주고, 아니면 한 사이트 동기화 | 인라인 |
| `download_attachment` | 가 | 첨부 받기 호출 하나. 경로를 다듬는 함수와 이미지인지 보는 함수는 그 결과를 다듬음 | `download_attachment` |

| CLI 커맨드(두 커맨드 줄에 하나씩) | 분류 | 이유 | 후 |
|---|---|---|---|
| `sites list` | 나 | 사이트마다 캐시와 인증을 읽는 반복, 출력 형식 셋 | 인라인 |
| `sites add` | 나 | 인증 저장 갈래 둘, 사이트 기록, 설정 고치기, 저장을 분기에서 직접 함 | 인라인 |
| `sites discover` | 나 | 저장된 OAuth를 쓸지 로그인할지 고르고, 받은 사이트를 반복으로 등록 | 인라인 |
| `sites enable` | 나 | 설정의 사이트를 직접 찾아 고치고 기록과 저장(`disable`과 같은 공통 단계) | 인라인 |
| `sites disable` | 나 | `enable`과 같은 꼴 | 인라인 |
| `sites remove` | 나 | 확인 묻기, 설정에서 지우기, 캐시 지우기가 같은 무게 | 인라인 |
| `wiki labels`(`confluence labels`) | 나 | 지울 라벨이 있으면 지우기, 아니면 더하기 | 인라인 |
| `alias install` | 나 | 셸 프로필 파일마다 읽고 고쳐 쓰는 반복을 직접 씀 | 인라인 |
| `alias uninstall` | 나 | 같은 꼴 | 인라인 |
| `alias status` | 나 | 같은 꼴 | 인라인 |

판단이 갈릴 수 있는 것 둘: `update_jira_issue`와 `update_confluence_page`는 고치기 API가 주된 일이라고 볼 수도 있다. 이 묶음은 미리보기도 따로 부르는 API이고 그 결과가 도구의 값이 되므로, 오프라인과 온라인을 고르는 분기와 같이 나로 둠. `sites remove`는 설정에서 지우는 호출이 값(`removed`)을 남기지만, 캐시를 지우는 호출과 확인 묻기도 같은 무게라 나로 둠(전과 같이 인라인).

### atlassian 전과 후

같은 SCIP(`atlassian.scip`, v0.8.7)으로 돌림. 전 실행 파일의 결과는 `<scratch>/w13-int/atl2.json`과 커맨드, 핸들러, 인라인 목록이 같음(비교함).

| 항목 | 전 | 후 |
|---|---|---|
| 커맨드 | 145 | 153 |
| MCP 커맨드(`adapters.mcpTools`) | 13 | 21 |
| MCP 인라인 | 24 | 16 |
| CLI 인라인 | 20 | 20 |
| `inlineHandlers` 전체(`TIMER` 하나 포함) | 45 | 37 |
| 전 커맨드 중 핸들러나 등록 위치가 바뀐 것 | | 0 |
| MCP 도구 37개(`tools/list`) 중 놓친 것 | 0 | 0 |
| CLI `--help` 말단 61개 이름(두 커맨드 줄) | 61, 61 | 61, 61 |

더해진 커맨드 8개는 위 표의 가 8개이고, 핸들러는 모두 `AtlassianClient`의 메서드다.

### 다른 저장소

| 대상 | 확인 | 결과 |
|---|---|---|
| uv | `cmp-expected.mjs`, 데이터 비교 | 90/90, 놓침 0, 핸들러 다름 0. 데이터 바이트 단위로 같음 |
| qdrant | `cmp-expected.mjs`, 데이터 비교 | 224/224, 놓침 0, 핸들러 다름 0. 데이터 바이트 단위로 같음 |
| mdBook | 데이터 비교 | 바이트 단위로 같음 |
| 감시 넷 | `node scripts/watch.mjs --work <scratch>/w14-1/watchwork` | 모두 기준 안(종료 0). mdbook 43, rust-playground 41, tokio-console 44, rustypaste 39 항목이 기준과 같음. 진입점 놓침 0, 핸들러 다름 0 |
| `scripts/check.sh` | | PASS |

`watch/baseline.json`과 `watch/expected/`, `watch/large/`의 정답 목록은 고치지 않음.

### 시험하지 않은 것

- 화면 비교(`screencmp.mjs`)는 돌리지 않음. 뷰어 코드와 `viewer/dist`를 고치지 않았고 `scripts/check.sh`의 골든 데이터도 그대로임
- 새 규칙이 실제 저장소에서 바꾼 것은 atlassian MCP 8개뿐이라, `if let Err`의 호출을 2단계 후보로 보는 것과 일찍 돌려주는 문장 규칙이 clap 분기에서 답을 바꾼 실제 사례는 없음. 고정 사례로만 확인함

### 남은 것

- 후보가 다른 후보의 결과를 받으면 뒤의 것을 빼므로 `let issue = fetch(&key)?; let r = update(&issue)?; Ok(json!({"issue": issue, "r": r}))`는 `fetch`를 고름. 실제 저장소에서 이 꼴은 보지 못했음
- 값을 만든 뒤 바꾸는 문장(`if let Some(u) = x { payload["user"] = json!(…) }`)은 따라가지 않음
- `if let Ok(x) = <호출>`, `if <호출>.is_ok()`처럼 `Err`가 아닌 꼴로 실패를 다루는 문장의 호출은 아직 2단계 후보가 아님
- `update_jira_issue`, `update_confluence_page`를 고치기 API로 보고 싶으면 미리보기 갈래를 일찍 돌려주는 문장 규칙에서 빼는 기준이 더 있어야 함

## 14단계 14-2 결과: clap 빌더의 중첩 이름

clap 빌더로 만든 중첩 서브커맨드의 id에 위 단계 이름을 모두 넣는다. 커맨드 정의(`Command::new`와 `.subcommand`)와 분기(`match m.subcommand()`, `if let … subcommand_matches`)를 따로 읽고 이름으로 맞춘다. 묶음은 커맨드로 두지 않고, 이름이 겹치면 둘 다 남기고 보고한다.

- 작업 위치: worktree `sbwt14/wt14-2`, 브랜치 `s14-2`, 시작 커밋 `e879f81`
- 데이터 형식은 바뀌지 않음. 새 항목 없음

### 1. 시작할 때의 모습

- clap 빌더는 `adapters.rs`의 derive 고리 안에서 `scrutinee`가 `.subcommand()`나 `.subcommand_name()`으로 끝나는 `match`의 분기만 봤다. 위 단계 이름은 같은 파일에서 그 분기를 둘러싼 분기의 이름뿐이었다
- 그래서 분기가 다른 함수에 있으면(`Some(("db", m)) => db::run(m)`, `db::run` 안의 `match m.subcommand()`) `db`가 커맨드가 되고 그 아래는 `tool migrate`처럼 위 단계 이름이 빠졌다. `Some(s) => match s { ("show", c) => … }`, `match m.subcommand().unwrap() { ("run", m) => … }`, `if let Some(m) = m.subcommand_matches("a")`는 아예 보지 않았다
- 맨 위 이름은 언제나 분기가 있는 파일의 실행 파일 이름이었다. `Command::new("…")` 정의는 설명(`.about`)을 이름으로 찾는 데만 썼다
- 빌더를 쓰는 곳: 감시 넷 중 mdBook만 빌더(`src/main.rs:24`, 한 단계). rust-playground, rustypaste, tokio-console, uv, qdrant, atlassian에는 빌더 분기(`.subcommand()`, `subcommand_matches`, `subcommand_name`)가 저장소 코드에 없다(rg로 확인. uv는 `uv-dev`의 CLI 문서 생성과 시험 코드만)

### 2. 바꾼 것

| 파일 | 내용 |
|---|---|
| `crates/atlas-extract/src/syntax.rs` | `Syntax::builders`: `Command::new("x")`(`App::new`, `SubCommand::with_name`. `std::process::Command`는 뺌)마다 이름, `.about`, 붙인 서브커맨드. 붙이는 것은 그 자리의 사슬, 그것을 담은 변수(`let mut app = …`, `app = app.subcommand(…)`), 커맨드를 돌려주는 함수 호출(이름이 적힌 자리를 남김). `.subcommands([…])`와 `vec![…]`, `.name("…")`. `Syntax::sub_ifs`: `if let Some(m) = x.subcommand_matches("a") { … } else if let …` 사슬을 `Arm` 모양으로 남김(`arms`와 따로 두어 MCP와 derive 어댑터는 보지 않음) |
| `crates/atlas-extract/src/clap_builder.rs`(새로) | 빌더 이름 짓기. 정의 나무(함수 호출은 SCIP로 그 함수 안의 맨 위 `Command::new`), 분기 나무(둘러싼 분기, 없으면 그 `match`가 있는 함수를 부르는 분기), 둘을 이름으로 맞춤(아래 3절) |
| `crates/atlas-extract/src/adapters.rs` | derive 고리의 빌더 갈래를 지우고 `clap_builder::find`의 결과를 같은 `picks`에 더함. 같은 이름 고르기 열쇠에 정의 커맨드를 더해 정의가 다른 같은 이름은 겹침으로 남김. `bin_of`를 `pub(crate)`로. 모듈 주석의 clap 빌더 줄. `block_handler`(14-1)는 건드리지 않음 |
| `crates/atlas-extract/src/lib.rs` | `mod clap_builder;` 한 줄 |
| `fixtures/extract-builder/`(새로) | 표준 라이브러리만 쓰는 workspace. `clap-shim`은 빌더 API 이름(`Command::new`, `name`, `about`, `alias`, `subcommand`, `subcommands`, `ArgMatches::subcommand`, `subcommand_name`, `subcommand_matches`)을 흉내 내고 실제로 낱말을 나눔. `tool`에 그 자리 중첩(`remote`), 다른 함수의 `Some(s) => match s`(`db`), 함수가 돌려주는 정의와 `if let` 사슬(`db snapshot`), 표로 부르는 묶음(`user`), `.name`으로 바꾼 이름, 별칭, 옵션만 읽는 `subcommand_name` `match`, 시험 모듈의 `match`, argv[0]로 고르는 두 번째 `tool` 커맨드 줄. 색인은 rust-analyzer 1.99.1로 만들고 경로를 지움. 외부 crate 없음 |
| `crates/atlas-extract/tests/builder.rs`, `builder_input.rs`(새로) | 커맨드 13개의 id, 루트, 등록 위치. 묶음 넷이 커맨드가 아님. 겹침 1줄, 인라인 0, `subcommands` 13, 설명 셋 |
| `crates/atlas-extract/examples/builder-index.rs`(새로) | 색인과 `workspace.json`을 다시 만듦 |
| `syntax.rs` 시험 `builder_commands`(새로) | 정의 다섯(변수, `vec![…]`, `.name`, 글자가 아닌 이름, 함수 호출), `std::process::Command`를 뺌, `if let` 사슬 둘이 같은 `match_at` |
| `docs/BUILD-GUIDE.md` 2.2 | 표의 clap 줄, 지금 하는 것의 clap 빌더, 빌더 이름 규칙 일곱 줄 |
| `README.md` | 고정 사례 표에 `fixtures/extract-builder/` 한 줄 |

### 3. 이름 규칙

1. 분기: `m.subcommand()`, `m.subcommand_name()`, `m.subcommand().unwrap()`(`expect`)에 거는 `match`, 그 `match`의 `Some(s)` 분기가 묶은 이름에 거는 `match s`, `if let … subcommand_matches("a")` 사슬. 패턴의 첫 문자열이 이름. 시험 코드 안은 보지 않음
2. 분기의 위 단계: 둘러싼 분기. 없으면 그 `match`가 있는 함수를 본문에서 부르는 분기(아래 분기를 품지 않은 것). 부르는 분기가 여럿이면 길마다 하나. 위 단계가 된 분기는 묶음
3. 정의에 맞추기: 맨 위 분기의 `match`가 고르는 이름을 서브커맨드로 가장 많이 가진 정의 커맨드에서 분기 이름을 따라 내려감. 같은 수가 여럿이면 그 `match`와 같은 파일의 것. 맨 위 이름은 정의 나무 꼭대기의 `Command::new` 글자(글자가 아니면 그 파일의 실행 파일)
4. 서브커맨드가 있는 정의 커맨드는 묶음이라 커맨드가 아님. 정의를 못 찾으면 전처럼 실행 파일 이름과 분기 이름들
5. 정의가 다른데 이름이 같으면 둘 다 남기고 ` #2`, `commandCollisions`. 같은 정의를 여러 `match`가 고르면 서브커맨드를 가장 많이 고르는 `match`(13-1과 같은 규칙)
6. 설명은 정의 커맨드의 `.about`, 없으면 핸들러 문서 주석

### 4. 확인한 것

- `bash scripts/check.sh`: PASS(fmt, clippy, 시험 전부, viewer/dist 그대로, 정답 파일 비교)
- 합성 고정 사례 `fixtures/extract-builder`: 손으로 쓴 정답과 같음. 시작 커밋 실행 파일로는 CLI 8개이고 `tool db`가 커맨드가 되며(묶음), `tool add`처럼 `user`가 빠지고, `db migrate`, `db reset`, `db snapshot create`, `db snapshot restore`, `user list`와 두 번째 커맨드 줄의 `status`가 없었음. 지금 13개, 겹침 1(`tool status`), 인라인 0
- 다른 고정 사례(`extract-clap`, `extract-arms`, `extract-mcp`, `extract-mini`, `extract-svc`, `extract-generic`)의 시험은 고치지 않고 통과

#### 실제 저장소: rustup

중첩 빌더 서브커맨드를 쓰는 공개 저장소로 rust-lang/rustup `1.26.0`(`5af9b94`, 2023-04-05)을 골랐다. clap 3 빌더로 `toolchain install`, `self update` 같은 두 단계 커맨드를 정의하고, `match matches.subcommand() { Some(s) => match s { ("toolchain", c) => match c.subcommand() { Some(s) => match s { ("install", m) => … } } } }`로 나눈다. `maybe_upgrade_data`는 다른 함수에서 `self upgrade-data`를 고른다. 실행 파일은 `rustup-init` 하나이고 argv[0]가 `rustup`이면 이 커맨드 줄을 쓴다.

- 잠금 파일: `lockage2.mjs`로 256개 모두 2026-11-11 이전 판
- 색인: `rustup run 1.99.1 rust-analyzer scip .` 1분 59초, 최대 메모리 1.5 GB
- 정답 목록(작업 폴더 `w14-2/rustup-expected.json`): 이 VM에서 `rustup-init`을 빌드해 `rustup` 이름으로 `--help`를 단계마다 따라 내려간 잎 커맨드 30개, 소스에서 읽은 숨긴 커맨드(`.hide(true)`) 셋(`dump-testament`, `install`, `uninstall`), 실행 파일 `bin:rustup-init`. 빌드는 옛 `time` 0.3.20이 지금 컴파일러에서 안 되어 빌드할 때만 0.3.36으로 올렸고(바뀐 잠금 파일 261개 모두 2026-11-11 이전), 끝난 뒤 잠금 파일을 되돌림. HOME, RUSTUP_HOME, CARGO_HOME은 빈 폴더
- 범위 밖으로 둔 것: `rustup show`(서브커맨드가 있는 묶음이면서 서브커맨드 없이도 돌아감. 묶음 규칙), clap이 더하는 `help`

| | 시작 커밋 | 14-2 |
|---|---|---|
| CLI 커맨드 | 1 (`rustup-init self upgrade-data`) | 33 |
| 정답 34개 중 찾음 | 1 (실행 파일만) | 34 |
| 놓침 | 33 | 0 |
| 더 찾음 | 1 (맨 위 이름이 `rustup-init`) | 0 |
| 이름 겹침, 인라인 | 0, 0 | 0, 0 |

핸들러는 이름과 따로 본다. `handle_epipe(show_active_toolchain(cfg, m))?`처럼 감싼 분기 일곱 개(`show` 셋, `toolchain list`, `target list`, `component list`, `override list`)는 지금 규칙(본문에서 처음 나오는 저장소 함수)대로 `handle_epipe`가 핸들러다. 14-1의 핸들러 고르기 쪽 일이라 고치지 않았다.

#### atlassian

| | 시작 커밋 | 14-2 |
|---|---|---|
| 데이터와 보고서 | | 바이트 단위로 같음 (`cmp`) |
| 커맨드 | 145 | 145 |
| `cmp-cli.mjs` 이름 | 122 / 122 | 122 / 122 |
| 핸들러 맞음 | 120 | 120 |
| 묶음 커맨드, 겹침 | 0, 0 | 0, 0 |

atlassian의 CLI는 derive라 빌더 규칙이 닿지 않는다. 시작 커밋 실행 파일의 결과는 `w13-int/atl2.json`과 저장소 이름 한 줄만 다르다(폴더 이름).

#### 다른 저장소

- uv, qdrant, mdBook(`mdbook.scip`): 시작 커밋 실행 파일과 데이터, 보고서가 바이트 단위로 같음. mdBook은 `Command::new(crate_name!())`라 맨 위 이름이 전처럼 실행 파일 `mdbook`
- 감시 넷(`node scripts/watch.mjs --work <내 복사본> --only <대상>`, 대상마다 따로 돌리고 대상의 `target`을 지움): 넷 모두 종료 0. 모든 항목이 기준과 같음(mdBook 43, rust-playground 41, rustypaste 39, tokio-console 44). 진입점 정답 대비 찾음 14/14, 22/22, 9/9, 11/11, 놓침 0, 더 찾음 0. `watch/baseline.json`은 고치지 않음
- 잠금 파일: 루트 `Cargo.lock`은 바뀌지 않음. 새 고정 사례의 `Cargo.lock`은 workspace 안 두 패키지뿐

### 5. 끝난 기준

| 기준 | 결과 |
|---|---|
| 고정 사례 정답과 같음 | 맞춤. `extract-builder` 13개, 묶음 넷 없음, 겹침 1줄 |
| 빌더를 쓰는 감시 대상(mdBook) 그대로이거나 바뀐 것마다 이유 | 그대로(바이트 단위, 감시 기준 안) |
| uv의 빌더 부분 그대로 | uv에는 빌더 분기가 없고 데이터가 바이트 단위로 같음 |
| 실제 저장소 비교 놓침 0이거나 이유 | rustup 정답 34개 중 놓침 0, 더 찾음 0 |
| `scripts/check.sh` PASS | PASS |

### 6. 남은 것

- 다른 함수에 있는 분기를 부르는 분기로 잇는 것은 합성 고정 사례로만 확인했다. rustup은 모든 분기가 한 함수 안에 있다. 다른 함수로 나누는 공개 저장소로는 아직 재 보지 않았다
- 부르는 분기는 한 단계만 본다(분기 본문에서 바로 부르는 함수). 사이에 함수가 더 있거나 표, 함수 포인터로 부르면 정의 나무로 맞추는 쪽에 맡긴다. 그때 같은 이름들을 가진 정의 커맨드가 서로 다른 파일에 여럿이면 모두에 커맨드를 만든다
- 읽지 않는 것: 상수 이름(`Command::new(CMD_INIT)`, `Some((CMD_INIT, m))`), `clap_app!`나 YAML로 만든 정의, 매크로가 만드는 분기, `.bin_name("cargo")`(cargo 플러그인의 맨 위 이름은 `Command::new` 글자가 됨), `let (name, m) = x.subcommand().unwrap(); match name { … }`
- `if let` 사슬의 공통 단계: `shared_calls`가 `match` 분기만 세므로 사슬에서는 비어 있다(핸들러 고르기는 14-1 쪽)
- 서브커맨드 없이도 돌아가는 묶음(`rustup show`)은 derive와 같이 커맨드가 아니다

### 7. 내 영역 밖의 파일

없음. 고친 파일은 `crates/atlas-extract/src/{adapters.rs, syntax.rs, lib.rs, clap_builder.rs}`, `crates/atlas-extract/tests/{builder.rs, builder_input.rs}`, `crates/atlas-extract/examples/builder-index.rs`, `fixtures/extract-builder/`, `docs/BUILD-GUIDE.md` 2.2, `README.md`의 고정 사례 한 줄, 이 문서. `adapters.rs`에서는 clap 부분(`find`의 빌더 갈래, `Pick`, 같은 이름 고르기 열쇠, 모듈 주석 한 줄)과 `bin_of`의 공개 범위만 고쳤다.

## 14-3 MCP 어댑터 넓히기 결과

계획: `docs/PLAN-rust-14.md`의 14-3. 작업 폴더는 worktree `wt14-3`(브랜치 `s14-3`, 시작 커밋 `e879f81`). 측정은 2026-11-26 11:40부터 12:20까지 개발 VM(8코어, 메모리 31GB)에서 했다. 14-1, 14-2, 14-4가 같은 VM을 쓰던 때라 부하(`uptime`의 1분 값)가 12시 무렵 20 안팎이었다. `<scratch>`는 이 세션의 scratchpad 폴더이고 이 묶음의 파일은 `<scratch>/w14-3`에 있다. 비교의 "전"은 main worktree의 release 실행 파일(11:17 빌드, `f37659d` 코드. `f37659d`부터 `e879f81`까지는 문서만 바뀜)을 복사한 것이고 "후"는 이 브랜치의 release 실행 파일을 복사해 고정한 것이다.

### 1. 기준 판정

| 기준 | 판정 |
|---|---|
| 실제 저장소의 도구 목록(가능하면 `tools/list`)과 맞춰 누락 0이거나 놓친 것마다 이유 | 맞춤. 공개 저장소 셋의 서버를 빌드해 stdio로 `tools/list`를 받았고, 도구 25개(5, 11, 9)를 모두 찾음. 누락 0, 더 찾은 것 0(3장) |
| 고정 사례 정답과 같음 | 맞춤. `fixtures/extract-mcp`에 손으로 만든 rmcp 라우트 여섯 꼴과 `#[serde(tag = "method")]` 서버를 더함. 기존 정답 일곱 개와 인라인 하나는 그대로이고 `tests/mcp.rs`가 MCP 커맨드 15개, 인라인 2개를 확인(2.2) |
| MCP가 없는 저장소의 데이터는 바이트 단위로 그대로 | 맞춤. uv, qdrant, mdBook은 같은 SCIP으로 전과 후의 데이터와 보고서가 같음. 감시 넷은 `watch.mjs`가 기준 안(종료 0)이고 전 실행 파일로 돌린 감시 결과와 같음(5장) |
| atlassian MCP 도구 37개를 그대로 찾음 | 맞춤. 데이터와 보고서가 전과 바이트 단위로 같음. 37개 중 커맨드 13, 인라인 24(4장) |
| `scripts/check.sh` PASS | 맞춤 |
| 2026-11-11 이전 판, 일반 User-Agent | 새로 받은 저장소 셋은 2026-11-11 이전 커밋이고 잠금 파일의 crate 모두 그 날짜 이전 판(`lockage2.mjs`). 이 저장소에는 새 crate 의존성이 없음. 고정 사례는 표준 라이브러리와 workspace 안의 proc-macro crate만 씀 |

### 2. 바꾼 것

#### 2.1 `crates/atlas-extract/src/mcp.rs`

`adapters.rs`는 바꾸지 않았다. 새 규칙은 모두 `mcp.rs` 안에 있고 핸들러를 고를 때 부르는 `arm_handler_shared`도 그대로 부른다. 그래서 14-1이 `block_handler`를 고치면 MCP 분기도 따라간다.

손으로 만든 rmcp 라우트(새 함수 `manual`). 파일 글자에 `ToolRoute`, `with_route`, `_tool::<`, `ToolBase` 중 하나가 있는 파일만 syn으로 다시 읽는다.

| 꼴 | 이름과 설명 | 핸들러 | 등록 위치 |
|---|---|---|---|
| `ToolRoute::new(도구, 함수)`, `ToolRoute::new_dyn(도구, 클로저)` | 도구 식에서 읽음(아래) | 넘긴 함수. 클로저면 그 안에서 부르는 저장소 함수가 하나일 때 그 함수 | `new`, `new_dyn` 줄 |
| `with_route((도구, 함수))` | 도구 식에서 읽음 | 넘긴 함수 | `with_route` 줄 |
| `with_route(함수.name("x").description("…"))` | `.name`, `.description`의 글자 | 사슬 맨 앞의 함수 | `with_route` 줄 |
| `with_async_tool::<T>()`, `with_sync_tool::<T>()` | `impl ToolBase for T`의 `fn name()`, `fn description()`이 돌려주는 글자 | `impl AsyncTool<S> for T`(또는 `SyncTool`)의 `invoke` | `with_async_tool` 줄 |

- 도구 식: 첫 두 인자가 글자 그대로인 호출(`Tool::new("x", "…", schema)`, `make_tool::<P>("x", "…")`), `Tool { name: …, description: … }`, 같은 함수에서 앞서 그런 값을 담은 `let` 이름, 그 값에 메서드를 더 부른 것. `"x".into()`, `Cow::Borrowed("x")`, `Some("x".to_string())`도 글자 그대로로 본다
- 이름이 글자 그대로가 아니면(`Tool::new(spec.name.clone(), …)`) 커맨드를 만들지 않는다
- 클로저 안에서 저장소 함수를 둘 이상 부르면 그 자리에서 일을 한다고 보아 `inlineHandlers`에 `MCP 도구이름 파일:줄`로 남긴다
- 시험 코드 안에서 만든 라우트는 보지 않는다. `T`와 impl의 타입은 SCIP 심볼로 맞추고 어느 쪽에 심볼이 없으면 이름으로 맞춘다
- 찾은 도구는 소스 차례(문서, 위치)로 쓴다. syn의 방문 차례는 메서드 사슬의 바깥부터라서 그대로 두면 차례가 뒤집힌다

`#[serde(tag = "method")]` enum(새 함수 `tagged_methods`, `variant_method`). 파일 글자에 `tag = "method"`와 `"tools/`가 함께 있는 파일만 읽는다. enum의 `#[serde(…)]`에 `tag = "method"`가 있고 variant의 `#[serde(rename = "tools/call")]`(또는 `"tools/list"`)가 있으면, 그 variant를 패턴에 쓴 분기를 메서드 문자열 분기와 똑같이 다룬다. 그 뒤는 13-3의 직접 만든 서버 규칙(닿는 문자열 `match` 모으기, 도구를 나누는 `match` 고르기, 설명 읽기) 그대로다.

- MCP에 묶인다는 근거는 rename 문자열이 MCP 메서드 이름 그대로라는 것이다. `tag = "method"`가 없는 enum의 같은 rename은 보지 않는다
- 패턴의 variant는 경로 마지막 이름 자리의 SCIP 심볼로 찾고, 색인에 variant 정의가 없으면 enum과 variant 이름으로 맞춘다
- `#[serde(…)]`의 키 읽기는 `parse_nested_meta`로 하고 `rename(serialize = "a")` 같은 중첩 목록은 건너뛴다

#### 2.2 고정 사례 `fixtures/extract-mcp`

정답이 걸린 기존 파일(`main.rs`, `router.rs`, `catalog.rs`)의 줄은 옮기지 않았다. 새 파일은 `tools.rs` 끝의 `pub mod` 세 줄로 붙였다. 그래서 기존 정답(등록 위치 `main.rs:61` 등)이 그대로다.

- `tools/sdk.rs`: rmcp의 `Tool`, `ToolRoute`, `ToolRouter`, `ToolBase`, `AsyncTool`, `SyncTool`, `CallToolHandlerExt`와 이름, 인자 차례가 같은 흉내. 일은 하지 않는다
- `tools/routes.rs`: 손으로 만든 라우트
- `tools/tagged.rs`: `#[serde(tag = "method")]` enum으로 요청을 받는 서버
- `mcp-macros`에 아무것도 만들지 않는 `#[derive(Deserialize)]`(`attributes(serde)`)를 더해 `#[serde(…)]`를 serde 없이 쓸 수 있게 함

| 경우 | 정답 |
|---|---|
| `let tool = Tool::new("ping", …); ToolRoute::new_dyn(tool, \|s, a\| ping(s, a))` | `ping`, 핸들러 `ping` |
| `ToolRoute::new(Tool::new("echo", …), Server::echo)` | `echo`, 핸들러 `Server::echo` |
| `with_route((make_tool("shout", "…"), Server::shout))` | `shout`, 설명 첫 문장 |
| `with_route(Server::whisper.name("whisper").description("…"))` | `whisper` |
| 저장소 함수 둘을 부르는 클로저(`tally`) | 인라인 `MCP tally …/routes.rs:64` |
| `with_async_tool::<StatsTool>()` | `stats`, 핸들러 `<StatsTool as AsyncTool<Server>>::invoke`, 설명은 `description()` |
| `with_sync_tool::<SizeTool>()`, `description()` 없음 | `size`, 설명은 `invoke`의 문서 주석 |
| `for job in jobs { … Tool::new(*job, …) … }`, 시험 코드의 `test_route` | 커맨드 없음 |
| `Request::ToolsCall(p) => call(…)`, `call` 안의 `match name { "lookup" => …, "define" => … }` | `lookup`, `define`, 설명은 `Request::ToolsList` 분기가 닿는 목록에서 |
| `tag = "method"` 없는 enum의 `Event::Called` 아래 `"audit"` | 커맨드 없음 |

`cargo check --all-targets`(1.99.1)가 경고 없이 통과한다. 색인은 `cargo run -p atlas-extract --example mcp-index`로 다시 만들었고(rust-analyzer는 `rustup run 1.99.1 rust-analyzer`를 부르는 작업 폴더의 대리 스크립트), 함수 16에서 52, call 엣지 15에서 48(dyn 3), `index.scip` 21,772 B에서 81,229 B가 됐다.

`tests/mcp.rs`는 MCP 커맨드 15개(전 7)의 이름, 핸들러, 설명, 등록 위치와 인라인 2개(전 1)를 확인한다. `mcp.rs`의 단위 시험에 글자 읽기(`lit_str`)와 `#[serde(…)]` 키 읽기를 더했다.

#### 2.3 문서

- `docs/BUILD-GUIDE.md` 2.2: 표의 MCP 서버 줄, 직접 만든 서버의 enum 분기, 손으로 만든 rmcp 라우트 규칙, 못 찾는 것
- README: 자동으로 찾는 프레임워크 줄의 MCP 서버, 파일 표의 `fixtures/extract-mcp/`

### 3. 실제 저장소

GitHub 코드 검색(`ToolRoute::new`, `with_async_tool`, `rename = "tools/call"`)으로 고른 작은 공개 저장소 셋이다. 각각 2026-11-11 이전 마지막 커밋으로 고정해 `<scratch>/w14-3/repos`에 받았고, `rustup run 1.99.1 rust-analyzer scip`로 색인했다. 서버는 `cargo +1.99.1 build --locked`로 빌드해 HOME과 XDG_CONFIG_HOME을 빈 폴더로 두고 stdio로 `initialize`, `notifications/initialized`, `tools/list`를 보냈다(`<scratch>/w14-3/toolslist.mjs`). 받은 목록은 `<scratch>/w14-3/*-expected.json`, 대조는 `cmp-mcp.mjs`.

| 저장소 | 커밋(날짜) | 꼴 | 잠금 파일 | 색인 | 빌드 |
|---|---|---|---|---|---|
| ncipollo/magick-mcp | `1660d4d`(2026-10-21) | rmcp 1.8.0, `Tool::new` + `ToolRoute::new_dyn`, `Router::with_tool` | 142개, 너무 새것 0 | 76.7초 | 59.6초 |
| jeffutter/notectl | `95975f9`(2026-08-14) | rmcp 3.1.2, `#[tool_router]` + `with_async_tool::<T>()` | 269개, 너무 새것 0 | 126.8초 | 3분 0초 |
| dristic/p4-mcp | `ad5d73a`(2025-09-09) | rmcp 없음, `#[serde(tag = "method")]` enum + 도구 이름 `match` | 164개, 너무 새것 0 | 18.2초 | 19.0초 |

p4-mcp는 `notifications/initialized`를 enum에 없는 메서드라며 버렸지만(경고 한 줄) `tools/list`에는 답했다.

| 저장소 | `tools/list` | 전: 찾음 | 후: 찾음(커맨드, 인라인) | 놓침 | 더 찾음 | 설명이 첫 문장과 같음 |
|---|---|---|---|---|---|---|
| magick-mcp | 5 | 0 | 5(5, 0) | 0 | 0 | 5 |
| notectl | 11 | 9 | 11(11, 0) | 0 | 0 | 11 |
| p4-mcp | 9 | 0 | 9(9, 0) | 0 | 0 | 0 |

- magick-mcp: 도구 파일마다 `fn check_tool_route() { let tool = Tool::new("check", "…", schema); ToolRoute::new_dyn(tool, |context| Box::pin(check_tool(context))) }`. 핸들러는 다섯 모두 클로저가 부르는 `check_tool` 같은 함수이고 등록 위치는 `new_dyn` 줄
- notectl: 9개는 13-3의 `#[tool]` 규칙이 전부터 찾던 것이고, 이번에 `with_async_tool::<search_tools::SearchTool>()`와 `IndexTool`의 `search`, `build_search_index`를 더 찾음. 핸들러는 `<SearchTool as AsyncTool<TaskSearchService>>::invoke` 같은 `invoke`
- p4-mcp: `MCPMessage::CallTool { id, params } =>` 분기가 부르는 `execute_tool`의 `match tool_name`이 도구를 나눈다. 아홉 분기 모두 인자를 읽은 뒤 마지막 식이 `self.p4_handler.execute(P4Command::…)`라서 핸들러가 모두 `P4Handler::execute`이다. 코드가 실제로 그 한 함수에 일을 맡기므로 맞는 값으로 본다
- p4-mcp의 설명 0개: 도구 목록을 생성자 `new()`에서 `HashMap` 필드에 넣고, `MCPMessage::ListTools` 분기는 `self.tools.values()`만 읽는다. 목록 분기에서 닿는 코드에 글자가 없어서 설명을 못 읽고, 핸들러 `execute`에도 문서 주석이 없다. 도구 이름은 찾으므로 누락은 아니다

세 저장소 모두 MCP 커맨드 밖의 데이터(커밋, 함수, 엣지, 다른 커맨드)는 전과 같다(`diffnonmcp.mjs`). 확인 메시지는 notectl의 `fn_library_called`(라이브러리가 부르는 구현 중 커맨드에서 닿지 않는 것)가 16개에서 14개로 준 것 하나만 바뀌었다. 이제 커맨드가 된 `AsyncTool`의 `invoke` 둘이 빠진 것이다.

### 4. atlassian

같은 SCIP(`atlassian.scip`, v0.8.7)으로 전과 후를 돌렸다. 데이터와 보고서가 바이트 단위로 같다. 서버가 메서드 문자열로 나누고 `ToolRoute`도 `tag = "method"` enum도 쓰지 않기 때문이다.

| 항목 | 전 | 후 |
|---|---|---|
| `tools/list` 37개 중 찾음 | 37 | 37 |
| MCP 커맨드 | 13 | 13 |
| 인라인(`MCP 도구이름 파일:줄`) | 24 | 24 |
| 설명이 첫 문장과 같음(커맨드 중) | 13 | 13 |

`<scratch>/w13-int/atl2.json`과는 4번째 줄의 저장소 이름(`atlassian`, `repo`)과 첫 함수의 심볼 앞부분이 다르다. 그 파일을 만들 때 쓴 폴더 이름이 달라서이고, 같은 폴더로 돌린 전과 후는 같다.

### 5. 다른 저장소

#### 5.1 uv, qdrant, mdBook

| 저장소 | SCIP | 데이터 | 전과 후 |
|---|---|---|---|
| uv | `w10-5/uv.scip` | 15,009,672 B | 데이터, 보고서 같음 |
| qdrant | `w11-3/qdrant.scip` | 28,634,002 B | 데이터, 보고서 같음 |
| mdBook | `mdbook.scip` | 588,253 B | 데이터, 보고서 같음 |

#### 5.2 감시 넷

`<scratch>/w9-2/work`를 `<scratch>/w14-3/work`로 복사해 `node scripts/watch.mjs --work <scratch>/w14-3/work --bin <고정한 후 실행 파일>`로 돌렸다. 종료 0, 네 대상 모두 기준과 같음(바뀜 0). 감시 기준(`watch/baseline.json`)은 바꾸지 않았다.

| 대상 | 커밋 | 색인 | build 전체 | 항목 | 진입점 정답 중 찾음 |
|---|---|---|---|---|---|
| mdbook | `cca0f83` | 45.3초 | 46.0초 | 43 | 14/14 |
| rust-playground | `6e39b19` | 94.2초 | 94.4초 | 41 | 22/22 |
| tokio-console | `b59758e` | 59.1초 | 59.9초 | 44 | 11/11 |
| rustypaste | `f7e20aa` | 53.3초 | 53.7초 | 39 | 9/9 |

같은 work 폴더에서 전 실행 파일로 `--out`만 바꿔 다시 돌렸다(종료 0). 네 대상의 데이터와 보고서가 후와 바이트 단위로 같다. 앞선 감시 결과(`<scratch>/w9-2/work/out`, 13-3 결과에 따르면 `880a5c0`의 실행)와는 tokio-console의 데이터와 보고서만 다르다. 같은 코드인 전 실행 파일의 결과와 후가 같으므로 이 묶음이 바꾼 것은 아니다.

#### 5.3 화면

뷰어 코드와 `viewer/dist`는 바꾸지 않았고(`check.sh`의 다시 만들기 비교 통과), 화면 비교 대상 페이지를 만드는 데이터(atlassian, 감시 넷, 고정 사례 `extract-mcp` 밖)가 바이트 단위로 같아서 화면 비교는 다시 돌리지 않았다.

### 6. 확인

- `cargo test -p atlas-extract --test mcp`, `mcp.rs`의 단위 시험 둘
- `bash scripts/check.sh` PASS
- `python3 ~/.claude/skills/stop-slop-ko/scripts/slop_scan.py docs/result-14/14-3.md(지금은 이 문서에 합침) docs/BUILD-GUIDE.md README.md --info`: WARN 0

### 7. 남은 것

- 이름이 데이터에서 오는 라우트는 커맨드가 되지 않는다. 검색에서 본 `54rt1n/herdr-simple-mcp`는 명세 목록을 돌며 `Tool::new(spec.tool_name.clone(), …)`로 라우트를 만든다(받아서 색인하지는 않음). 이름을 정할 글자가 소스에 없다
- `const` 이름(`fn name() -> Cow { NAME.into() }`, `Tool::new(TOOL_NAME, …)`)은 따라가지 않는다
- 도구 목록을 생성자에서 필드에 넣는 직접 만든 서버(p4-mcp)는 설명을 못 읽는다. `"tools/list"` 분기가 읽는 필드에 값을 넣는 곳까지 따라가면 읽을 수 있다
- 도구 이름을 `HashMap`에서 찾아 부르는 서버(`match` 없이 `tools.get(name)`)는 여전히 못 찾는다
- rmcp `ToolRouter`를 `+`로 합치거나 `#[tool_router(router = …)]`로 이름을 바꾼 라우터는 `#[tool]` 규칙이 메서드를 그대로 찾으므로 따로 보지 않았다. 실제 저장소로는 확인하지 않음
- 검색에서 본 큰 저장소(BeaconBay/ck, patchloom 등)는 크기 때문에 받지 않았다

## 14-4 큰 커맨드 목록의 터미널과 데스크톱 결과

계획: `docs/PLAN-rust-14.md`의 14-4. 측정은 2026-11-26 11:42~12:36(UTC), 이 저장소의 개발 VM(8코어, 31GB)에서 함. 다른 묶음 셋이 같은 VM에서 빌드하던 때라 부하 평균(`/proc/loadavg`의 1분 값)이 1.3~24로 오르내렸고, 표마다 잰 때의 부하를 적음.

입력은 13단계 main 실행 파일로 만든 atlassian 데이터(`atl2.json`, 커맨드 145: HTTP API 29, CLI 102, MCP 13, 실행 파일 1. 함수 1,913, 스냅샷 1)와 그 페이지(`atlassian-13.html`). 비교용 56k는 `synth3.json`.

### 기준

| 기준 | 결과 |
|---|---|
| 잰 수치와 부하 | 아래 "측정"의 표. 터미널은 모든 키가 6.3ms 안. 데스크톱은 첫 화면 1,267~1,348ms(캐시 있음), 커맨드 클릭은 그래프 지도 보기에서 가운데 값 150~154ms, 호출 트리 보기에서 72~79ms(부하 2.8~4.9) |
| 웹과 같은 그룹(MCP 포함)이 보임 | 지킴. 터미널, 데스크톱, Chromium 모두 HTTP API 29, CLI 102, MCP 13, 실행 파일 1을 이 차례로 보임. 데스크톱과 Chromium은 버튼 145개가 다 그려지고 그룹마다 버튼 수가 제목의 수와 같음 |
| 고쳤다면 `scripts/check.sh`, `scripts/check-desktop.sh` PASS와 화면 비교 그대로 | 지킴. 둘 다 PASS. 화면 비교 항목 1,060개(strata 234, synth-small 230, extract-mini 171, extract-svc 220, statechart-strata 205)가 `base11-*.json`과 모두 같음(다른 항목 0, 콘솔 로그 0) |

### 바꾼 것

#### 지도 시점을 정할 때 지도 크기를 한 번만 읽음 (`viewer/src/app/graph.ts`, `viewer/dist/app.js`)

- 찾은 것: 데스크톱에서 커맨드를 누르면 대부분 100ms를 넘음. Chromium에서 커맨드 145개를 차례로 누르며 CPU 프로파일을 뜨니, 자기 시간이 가장 큰 것이 `getBoundingClientRect`(145번 클릭에 3,075ms, 부하 4.7)였음. 지도를 다시 그린 뒤 시점을 정하는 `fit`, `initialView`, `centerOn`, 미니맵 테두리를 옮기는 `updateMiniVP`가 각자 `#gsvg`의 크기를 다시 읽음. 그 사이에 지도의 `transform`과 미니맵 속성을 바꾸므로, 읽을 때마다 브라우저가 페이지 배치를 다시 함. 페이지에서 `#gsvg`의 `getBoundingClientRect` 호출을 세니 atlassian 커맨드 클릭 145번 중 127번이 네 번, 13번이 다섯 번, 5번이 두 번 읽었음
- 고침: `measured`가 지도 크기를 한 번 읽어 두고, 그동안 위 네 함수가 그 값을 씀(`mapBox`). `renderGraph`의 시점 단계, `fit`(맞춤 단추, 창 크기 바뀜), `focusSel`(선택한 함수로)에 씀. 시점 단계는 `#gsvg`의 크기를 바꾸지 않으므로 읽는 값은 같음
- 남겨 둔 읽기: 그 단계의 첫 읽기 하나. 넓은 창(1101px 넘음)에서 지도 칸은 커맨드 머리말(설명, crate 칩)이 차지하고 남은 높이를 채우므로, 커맨드를 바꿀 때 크기가 달라질 수 있어 앞서 읽은 값을 쓰면 안 됨. 끌기, 휠, 확대 단추는 전처럼 이벤트마다 읽음
- 고친 뒤 같은 145번이 모두 한 번 읽음
- 확인: 고치기 전과 뒤 페이지(같은 실행 파일로 atl2.json을 패킹하고 뷰어만 다름)에서 커맨드 145개를 차례로 누르고, 다섯 번마다 선택한 함수로와 맞춤, 일곱 번마다 촌수 목록의 첫 커맨드를 눌러 `#vp`의 `transform`과 미니맵 테두리 값을 224번 적음. 두 페이지의 224개가 모두 같음
- `viewer/dist/atlas.wasm`과 `engine.js`는 바이트 단위로 같고 `app.js`만 바뀜(183,928바이트)

#### 터미널 커맨드 목록 측정 example (`crates/atlas-tui/examples/cmdlist.rs`, 새 파일)

- `timing` example은 커맨드 목록에서 아래로 20번만 감. 큰 커맨드 목록을 보려고 목록 전체를 내려가고, 모든 커맨드에서 Enter, 그룹 제목이 화면에 나오는지, `f`로 거르기, 칸과 보기 바꾸기를 키마다 재는 example을 더함. 셋째 인자로 폴더를 주면 단계마다 화면을 텍스트 파일로 씀
- 사용: `cargo run --release -p atlas-tui --example cmdlist -- <atlas-data.json> [width height [out-dir]]`

### 측정

#### 터미널 (`cmdlist` example, 세 번씩, 부하 3.0)

| 항목 | 80x24 | 160x50 |
|---|---|---|
| 열기(읽기와 파싱, 앱, 첫 그리기) | 25~28ms | 26~29ms |
| 목록 끝까지 아래로 144번 | 가운데 값 0.67~0.68ms, 최대 0.87~1.33ms | 가운데 값 1.02~1.04ms, 최대 1.65~1.87ms |
| 커맨드 145개마다 Enter(호출 트리를 만듦) | 가운데 값 0.45~0.47ms, 최대 0.76~1.12ms | 가운데 값 1.74~1.88ms, 최대 2.72~3.32ms |
| MCP 첫 커맨드(`MCP get_myself`) Enter | 0.42~0.44ms | 1.87~2.34ms |
| `f`로 "mcp" 거르기(키 다섯) | 최대 0.88~1.29ms, 18개 남음 | 최대 1.70~2.60ms, 18개 남음 |
| 칸과 보기 바꾸기 30번(2, 3, Tab, i, t, c, ?, r, /) | 최대 1.35~1.40ms | 최대 2.15~6.26ms |
| 모든 키 336번 | 가운데 값 0.61~0.63ms, 최대 1.35~1.40ms | 가운데 값 1.36~1.46ms, 최대 3.29~6.26ms |
| 목록을 내려가며 화면에 나온 그룹 제목 | 4개 모두 | 4개 모두 |

- "mcp"로 거르면 MCP 13개와 설명에 mcp가 들어간 CLI 5개(`atlassian mcp` 등)가 남음
- 처음 한 번(부하 11.7~12.2)도 같은 꼴: 열기 27~55ms, 모든 키 최대 2.03ms(80x24), 4.99ms(160x50)
- `timing` example(200x50, 부하 3.0): 열기 55ms, 키 109번 가운데 값 1.4ms 최대 5.8ms, 가장 큰 커맨드 `bin:atlassian`(함수 1,642개, 트리 209줄) Enter 2.5ms. 스냅샷이 하나라 회차는 건너뜀. 11-5의 uv(커맨드 85, 열기 150~210ms, 키 가운데 값 3.0~6.1ms, 부하 8.2~8.4)보다 작은 데이터임
- 실제 터미널: tmux 80x24와 160x50에서 `repo-atlas tui atl2.json`을 열고 `G`, 위로 셋, Enter, `q`. 두 크기 모두 종료 코드 0, 화면은 위 example의 화면 파일과 같은 꼴

##### 긴 커맨드 이름

- 가장 긴 id는 `MCP upload_confluence_attachment`(32자). CLI 중 가장 긴 것은 `confluence jira move-to-sprint`(30자). 80x24에서는 한 칸에 커맨드 목록만 보이므로 모든 이름이 다 들어감. 160x50의 커맨드 칸(안쪽 30칸)에서는 `MCP move_jira_issues_to_spri…`, `MCP upload_confluence_attach…`처럼 끝을 `…`로 자르고, 30칸에 딱 맞는 `confluence daemon restart`, `MCP update_jira_custom_fields`는 자르지 않음
- 커맨드 아래 줄(설명, 함수 수, 촌수)은 칸보다 길면 `…`로 자름. 80x24에서 MCP 커맨드는 설명이 길어 함수 수가 잘려 보이지 않음(`Return the currently authenticated Atlassian user profile. · 함수 76개 · …`)
- 맨 위 줄(저장소 이름과 보는 커밋)과 키 줄, 호출 트리 줄의 호출 조건(`[me.id.`)은 칸 끝에서 `…` 없이 잘림. 고정 사례의 90x30 화면 파일도 같은 꼴이라 이번 데이터에서 새로 생긴 것은 아님

#### 데스크톱 (WebKitGTK, Xvfb 1920x1200, `REPO_ATLAS_PROBE`)

`check-desktop.sh`로 빌드한 `desktop/target/release/repo-atlas-desktop`에 atl2.json을 엶. 캐시와 설정 폴더는 `XDG_CACHE_HOME`, `XDG_CONFIG_HOME`로 작업 폴더 아래에 둠. 커맨드 클릭은 새 탐침(`<scratch>/w14-4/cmd-probe.base.js`)으로 잼: 커맨드 목록이 다 그려지기를 기다려 그룹 제목과 버튼 수를 적고, 모든 커맨드 버튼을 목록 차례로 한 번씩 눌러(`button.click()`) requestAnimationFrame 두 번까지의 시간과 그중 클릭 처리 JS 시간을 적음. gap은 다 그려진 뒤 1.5초를 쉬고 클릭 사이에 400ms, nowait은 쉬지 않음(11-1과 같은 뜻).

##### 고친 뒤 (이 묶음의 데스크톱, atl2.json)

| 항목 | 부하 | 값 |
|---|---|---|
| 첫 화면, 캐시 폴더를 비우고 처음 | 5.5 | 5,654ms(패킹 끝 256ms, 페이지 498ms) |
| 첫 화면, 페이지 캐시 있음(두 번) | 4.9 | 1,267ms, 1,348ms |
| 첫 화면, 패킹한 HTML | 4.9 | 1,325ms |
| 커맨드 145번, 그래프 지도, gap | 4.9~2.8 | 45~322ms, 가운데 값 154ms, 100 넘음 132번. JS 가운데 값 72ms |
| 커맨드 145번, 그래프 지도, nowait | 2.9~3.5 | 49~303ms, 가운데 값 150ms, 100 넘음 124번. JS 가운데 값 65ms |
| 커맨드 145번, 호출 트리, gap | 2.8~2.9 | 38~246ms, 가운데 값 79ms, 100 넘음 42번. JS 가운데 값 12ms |
| 커맨드 145번, 호출 트리, nowait | 3.5~3.4 | 32~166ms, 가운데 값 72ms, 100 넘음 6번. JS 가운데 값 7ms |
| 지도 노드 클릭(`scripts/click-probe.js`, gap) | 3.4~3.5 | 커맨드 지도(첫 커맨드 `GET /health`, 노드 8) 47~119ms, 전체 저장소 지도 19~22ms |
| 지도 노드 클릭(nowait) | 3.5 | 커맨드 지도 62~100ms, 전체 저장소 지도 32~33ms |

- 그룹 제목: HTTP API 29, CLI 102, MCP 13, 실행 파일 1. 버튼 145개, 그룹마다 29, 102, 13, 1. 커맨드 이름(`.p`)이 칸을 넘는 버튼 0(목록 폭 275px). 페이지 오류 0
- 첫 화면 5,654ms는 캐시 폴더가 비었을 때만이고, 같은 폴더로 다시 열면 1.3초 안팎. 맨 처음 잰 한 번(부하 15~18, 시작 커밋 데스크톱)은 빈 폴더에서 33,519ms였고 그 실행의 첫 클릭들도 2~3초였음. 클릭이 갈수록 빨라졌고, 다음 실행부터 같은 폴더에서는 1.7초. 폴더 안의 무엇(Mesa 셰이더 캐시, WebKit 캐시, 페이지 캐시)이 시간을 줄이는지는 가르지 않음

##### 고치기 전과 뒤 (데스크톱, 같은 실행 파일로 패킹한 페이지 둘을 번갈아)

| 판 | 방식 | 부하 | 가운데 값 | 최대 | 100 넘음 | JS 가운데 값 |
|---|---|---|---|---|---|---|
| 전 | nowait | 13.8~12.4 | 211ms | 504ms | 139 | 105ms |
| 뒤 | nowait | 12.4~10.4 | 161ms | 348ms | 128 | 64ms |
| 전 | gap | 10.4~3.1 | 155ms | 273ms | 129 | 86ms |
| 뒤 | gap | 3.1~2.3 | 139ms | 276ms | 115 | 65ms |
| 뒤 | nowait | 2.3~2.8 | 151ms | 257ms | 124 | 63ms |
| 전 | nowait | 2.8~2.8 | 158ms | 255ms | 129 | 79ms |
| 뒤 | gap | 2.8~2.1 | 135ms | 257ms | 113 | 63ms |
| 전 | gap | 2.1~2.0 | 148ms | 263ms | 129 | 85ms |

- 모두 그래프 지도 보기, 커맨드 145번. 부하가 비슷한 둘째 판(2.0~2.8)에서 JS 가운데 값이 79~85ms에서 63ms, 클릭 가운데 값이 148~158ms에서 135~151ms
- 시작 커밋 데스크톱으로 atl2.json을 열어 처음 잰 값(부하 11~18): 그래프 지도 gap 64~1,329ms(100 넘음 140/145), 호출 트리 gap 43~625ms(JS 5~207ms), 그래프 지도 nowait 65~640ms(JS 15~354ms). 부하가 높을 때라 위 표와 견주지 않음
- 56k(`synth3.json`을 패킹한 페이지, 커맨드 310개 중 고르게 48개, gap): 이 페이지는 히스토리가 있어 영향 범위 보기로 열림. 탐침이 그래프 지도 탭을 누른 뒤 번갈아 세 번씩(부하 0.9~2.0) 잼. 가운데 값이 전 352, 352, 358ms, 뒤 359, 350, 363ms이고 JS 가운데 값은 307~317ms로 같음. 100 넘음은 48번 중 47~48번. 크기 읽기는 2~5번에서 1번으로 줄지만(Chromium에서 셈), 56k에서는 그 배치가 싸서 줄어든 몫이 보이지 않음
- 영향 범위 보기로 연 채 커맨드 48개를 누른 것(지도를 다시 그리지 않음, 부하 4.2~5.9): 전 112, 142, 112ms, 뒤 116, 159, 113ms(가운데 값)

#### Chromium (headless 1440x900, 같은 페이지)

| 항목 | 부하 | 값 |
|---|---|---|
| 시작 커밋 페이지(`atlassian-13.html`), 커맨드 목록까지 | 9.7 | 1,222ms. 버튼 145개 다 그려짐 1,255ms. 그룹 4개 같음 |
| 같은 페이지, 커맨드 145번(gap, 그래프 지도) | 9.7~10.2 | 19~284ms, 100 넘음 40번 |
| 전 페이지, 커맨드 145번(쉬지 않고, 프로파일러 켬) | 1.4 | 18~156ms, 가운데 값 79ms, 100 넘음 21번. JS 가운데 값 50ms. `getBoundingClientRect` 자기 시간 2,914ms |
| 뒤 페이지, 같은 방식 | 1.4 | 14~167ms, 가운데 값 67ms, 100 넘음 11번. JS 가운데 값 36ms. 같은 시간 1,599ms |

- 시작 커밋 페이지와 이 묶음의 실행 파일로 패킹한 전 페이지는 바이트 단위로 같음
- 13단계의 참고값(커맨드 목록까지 1,212~1,260ms)과 같은 범위

#### 56k와 견줌

- 11-5의 56k 터미널은 열기 2,133ms, 키 109번 가운데 값 8.1ms(부하 6.7~8.5). atlassian은 함수가 1,913개라 열기 25~55ms, 키는 1ms 안팎
- 그래프 지도 보기의 데스크톱 커맨드 클릭은 56k가 더 느림: 가운데 값 350~363ms(부하 0.9~2.0), atlassian 135~151ms(부하 2.0~2.8). 11단계까지는 지도 노드 클릭만 쟀고 커맨드 버튼 클릭은 재지 않았음
- Chromium에서 56k 그래프 지도 보기 커맨드 48번(부하 1.5~1.6): 가운데 값 267ms(전과 뒤 같음), JS 가운데 값 236~238ms. 지도 노드는 가운데 값 441개이고 48번 중 46번이 canvas 지도. 프로파일에서 JS는 지도 배치(`buildLayout`, wasm `scene`, 클릭마다 약 85ms), canvas 그리기(약 55ms), 강조(약 57ms), Solid 갱신(약 49ms)으로 나뉨

### 확인

- `scripts/check.sh` PASS(fmt, clippy `--all-targets -D warnings`로 새 example 포함, 시험, 뷰어 dist 다시 빌드 비교, `golden.mjs --check`)
- `scripts/check-desktop.sh` PASS(고친 뷰어로 다시 빌드)
- 화면 비교: 고정 사례 다섯을 이 묶음의 실행 파일로 패킹해 `screencmp.mjs`로 1,060개. `base11-*.json`과 다른 항목 0, 콘솔 로그 0
- 지도 시점 값: 위 "바꾼 것"의 224개가 전과 뒤에서 같음
- 터미널 화면 정답 파일(`tests/screens/`): 터미널 코드는 바꾸지 않았고 `check.sh`의 시험이 그대로 통과
- 잠금 파일: `Cargo.lock`, `desktop/Cargo.lock`, `viewer/package-lock.json` 바뀌지 않음. 새 의존성 없음
- 엔진 계산과 데이터 형식은 바꾸지 않음. 추출기(`crates/atlas-extract`)는 건드리지 않음

### 다른 저장소

- 추출기를 바꾸지 않았으므로 uv, qdrant, mdBook, 감시 넷의 데이터는 그대로임. 다시 추출하거나 감시를 돌리지 않음
- 뷰어 변경은 지도 시점 단계에서 크기를 읽는 횟수만 줄임. 웹 화면은 위 화면 비교와 시점 값 비교로 확인함

### 남은 것

- 데스크톱 커맨드 클릭(atlassian): 고친 뒤에도 그래프 지도 보기에서 가운데 값 135~154ms(부하 2~5)로 100ms를 넘음. JS가 60~70ms이고 나머지는 WebKit의 배치, 그리기, llvmpipe 합성. Chromium 프로파일에서 남은 JS는 남겨 둔 첫 배치 읽기(클릭마다 약 11ms), 지도 SVG 문자열 만들기, 강조(`applyHighlight`), 함수 칸(`inspect`), canvas 그리기, 배치(wasm)로 고루 나뉨. canvas 지도에서도 노드마다 SVG `<g>`를 만드는 것, 머리말과 지도를 한 번의 배치로 묶는 것은 화면 구조를 바꾸는 일이라 하지 않음. GPU가 있는 데스크톱과 조용한 VM에서는 재지 않음
- 56k 그래프 지도 보기의 커맨드 클릭: 데스크톱 350~363ms, Chromium 267ms. 대부분 지도 배치(wasm)와 canvas 그리기라 이 묶음에서 고치지 않음. 배치 결과를 커맨드마다 미리 만들어 두거나 배치를 줄이는 일은 지도 계산을 바꾸는 일임
- 호출 트리 보기의 데스크톱 클릭은 JS가 7~12ms인데 gap에서 145번 중 42번이 100ms를 넘음. 클릭 사이 400ms 동안 함수 칸의 촌수 목록이 나머지 줄을 그리는(`progressive`) 것과 관련 있어 보이나 가르지 않음
- 데스크톱에서 캐시 폴더가 빈 첫 실행이 5.7초(부하 5.5), 부하가 높을 때 33.5초. 무엇이 걸리는지 가르지 않음
- 촌수 목록의 빈 경유 이름: `spawn` 엣지(atlassian 139개)에는 `via`가 없어, 엔진의 `kinship`(`crates/atlas-engine/src/view.rs:150`)이 경유 이름에 빈 문자열을 넣음. 그래서 웹(`viewer/src/app/panels.tsx:111`)과 터미널(`crates/atlas-tui/src/draw.rs:855`) 모두 `간접` 뒤에 이름 없이 구분 기호만 남거나(`CLI atlassian tui`), 첫 이름이 비어 쉼표로 시작함(`CLI atlassian serve`, `, CoreEvent 채널`). 엔진 결과가 바뀌는 일이라 이 묶음에서 고치지 않음. 고치면 spawn 엣지가 있는 고정 사례(synth-small, extract-svc, extract-mini)의 정답 파일이나 화면 비교 항목이 바뀔 수 있음
- 터미널은 큰 키 시간이 없어 고치지 않음. 80x24에서 MCP 커맨드의 함수 수가 설명에 밀려 잘리는 것은 그대로 둠
- 데스크톱의 끌기, 휠, 키보드, 검색은 재지 않음. 커맨드 클릭은 프로그램으로 `click()`을 부른 것이고 실제 마우스(xdotool)로 누르지 않음

### 범위 밖에서 고친 파일

- 없음. 바꾼 파일은 `viewer/src/app/graph.ts`, `viewer/dist/app.js`(데스크톱이 같은 뷰어를 씀), `crates/atlas-tui/examples/cmdlist.rs`, 이 문서
