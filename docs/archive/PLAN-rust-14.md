# Rust 전환 14단계 계획: 13단계에서 남은 repo-atlas 쪽 항목

13단계 결과(`docs/RESULT-rust-13.md`의 "남은 것") 중 사용자가 `atlas.toml`로 채울 것이 아니라 repo-atlas가 스스로 해야 하는 것을 다룬다. 권장한 차례는 14-1, 14-2, 14-3, 14-4이고, 진행은 넷을 나란히 하되 main에는 이 차례로 옮긴다.

- 데이터 형식: `repo-atlas/1`에 선택 항목만 더할 수 있음
- 진행: 하위 에이전트 넷이 stackbite Seat에서 각자 worktree로 나란히 진행. 결과는 `docs/RESULT-rust-14.md`로 모음
- 고정 사례는 합성 코드. atlassian 저장소의 코드와 정답 목록은 커밋하지 않음

## 1. 네 묶음

| 묶음 | 내용 | 고치는 곳 | 끝난 기준 |
|---|---|---|---|
| 14-1 분기 값의 `let` 따라가기 | 여러 문장 분기의 마지막 값이 `let` 이름으로 만든 값일 때(`let executed = client.transition_issue(…)?; let payload = json!({… executed …}); Ok(payload)`), 그 값이 어느 호출의 결과에서 왔는지 따라가 핸들러를 고름. 정할 수 없으면 지금처럼 인라인 | `crates/atlas-extract`의 `block_handler`, 합성 고정 사례 `extract-arms`에 사례 추가, `docs/BUILD-GUIDE.md` 2.2 | 고정 사례 정답과 같음. atlassian MCP 인라인 24개와 CLI 인라인 20개를 하나씩 "규칙의 빈틈"과 "실제로 그 자리에 쓴 코드"로 나누고, 빈틈은 맞는 핸들러가 됨. uv 90, qdrant 224, 감시 넷 그대로이거나 바뀐 것마다 이유 |
| 14-2 clap 빌더의 중첩 이름 | `Command::new("a").subcommand(Command::new("b"))`와 `matches.subcommand()`의 `Some(("b", m))` 분기로 만든 중첩 서브커맨드의 id에 위 단계 이름을 모두 넣음. 묶음은 커맨드로 두지 않음. 겹치면 둘 다 남기고 보고 | clap 빌더 어댑터, 새 합성 고정 사례, `docs/BUILD-GUIDE.md` 2.2 | 고정 사례 정답과 같음. 빌더를 쓰는 감시 대상과 uv의 빌더 부분 그대로이거나 바뀐 것마다 이유 |
| 14-3 MCP 어댑터 넓히기 | rmcp를 쓰는 공개 저장소 하나 이상으로 실제 검증. rmcp `ToolRouter::with_route`로 만든 라우터. 할 수 있으면 `#[serde(tag = "method")]` enum으로 나누는 서버(MCP에 묶인다는 근거가 있을 때만) | `crates/atlas-extract/src/mcp.rs`, 고정 사례 `extract-mcp`에 사례 추가, `docs/BUILD-GUIDE.md` 2.2 | 실제 저장소의 도구 목록(가능하면 `tools/list`)과 맞춰 누락 0이거나 놓친 것마다 이유. 고정 사례 정답과 같음. MCP가 없는 저장소의 데이터는 바이트 단위로 그대로 |
| 14-4 큰 커맨드 목록의 터미널과 데스크톱 | atlassian 데이터(커맨드 145)로 터미널 화면(`repo-atlas tui`)과 데스크톱 앱의 커맨드 목록, 클릭, 그룹 표시를 잼. 느리거나 깨지면 고침 | 재기만 하거나 `crates/atlas-tui`, `desktop` | 잰 수치와 부하. 웹과 같은 그룹(MCP 포함)이 보임. 고쳤다면 `scripts/check.sh`, `scripts/check-desktop.sh` PASS와 화면 비교 그대로 |

## 2. 규칙

- 13단계와 같음: 2026-11-11 이전 판만, 일반 User-Agent, 남의 저장소 코드는 커밋하지 않음, 잰 것만 씀, stop-slop-ko 검사 WARN 0, `scripts/check.sh` PASS, 커널과 시스템 설정은 바꾸지 않음
- 14-3에서 새로 받는 공개 저장소는 2026-11-11 이전 커밋으로 고정하고, 그 잠금 파일의 crate도 그 날짜 이전 판인지 확인함
- 14-1과 14-2는 같은 파일(`adapters.rs`)을 고칠 수 있으므로 함수 단위로 나눔. 14-1은 핸들러 고르기, 14-2는 이름 짓기만
