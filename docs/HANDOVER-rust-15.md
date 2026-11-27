# Rust 15단계 인수인계: Windows PC에서 Linux 개발 VM으로

2026-11-27 13:20 KST. 15단계 계획은 `docs/PLAN-rust-15.md`, 결과는 `docs/RESULT-rust-15.md`.

## 지금 상태

- 브랜치 `s15`(origin에 올림). `1aa2d8d`(main) 위에 15단계 커밋이 모두 있음
  - `91fa842` 바탕: 계획과 검토, W1 경로, W3 CRLF 템플릿
  - 15-1~15-5 묶음 커밋과 합침 커밋, `817e791` 하위 폴더 workspace 히스토리 수정
  - 결과 문서와 이 문서
- main에는 아직 옮기지 않음
  - Windows PC의 main 작업 폴더(`C:/Users/user/source/repo-atlas`)에 `crates/atlas-pack/src/lib.rs`의 커밋하지 않은 수정이 있음. 같은 CRLF 처리가 `91fa842`에 있어 옮길 때 겹침
  - `.gitattributes`(`635f5ef`)는 C3-4와 넣는 때를 맞춤
- 15-1~15-6 측정은 모두 끝남. Windows PC에서 돌던 Seat와 시험은 없음
- Windows에서 `cargo test --workspace`는 197 통과, 1 실패(`cpp_build_is_the_same_with_more_processes`, C3-4 범위)

## VM에서 이어 할 것

결과 문서 "재지 못한 것"이 그대로 할 일이다. 이 PC에는 데이터가 없었다.

1. `git fetch origin s15 && git switch s15`
2. `scripts/check.sh` 전부(웹 화면 빌드 포함, `wasm-bindgen 0.2.130`과 `viewer/node_modules`가 있는 VM에서), `scripts/smoke.sh`
3. 14단계 기준과 다시 잼: mdBook, uv(커맨드 90), qdrant(224), 감시 넷(`node scripts/watch.mjs --edge-sample`)
   - 바뀔 수 있는 곳: 15-2 `dyn`(trait 기본 구현 → override), 15-3 `None` 분기 커맨드(tokio-console), 15-4 dev 의존 전용 crate와 요청 분류, 15-5 `select!`와 `chan`
   - 바뀌면 까닭을 적고 기준(`watch/baseline.json`, 정답 파일)을 바꿈. 결과는 `docs/RESULT-rust-15.md`의 "합친 뒤 확인"에 더함
4. 고르면 할 것: Linux에서 M1의 `88e9b4968`을 다시 재기. Windows에서는 `cfg(unix)` 코드가 꺼져 바뀐 함수가 0이었음(A3). Linux 지도에서 무엇을 고르는지 보면 A3 자료가 됨
5. 끝나면 main에 옮김. C3 쪽과 때를 맞춤

## 측정 자료 (git에 없음)

- Windows PC의 `C:/Users/user/source/WorkStackBite-merge/repo-atlas-20261127/handover-rust-15-runs.tar.gz`
  - 12.0 MB, 파일 273개, sha256 `8427abc2bea5c2a89201121028b60e929c345f53146c2d350fbc8967e5acbfb9`
  - `runs/` 아래의 6 MB 이하 파일: 묶음별 RESULT.md와 보고서, M1의 `diff.json`, `select-*.json`, `timing.json`, `mem.csv`, 회귀 patch, 기준·회귀·단독 재실행 로그, 집계 스크립트, `answers/`(작업자에게 준 답과 덧붙임)
  - 뺀 것: 데이터 JSON(40 MB대, 다시 만들 수 있음), `target`, WorkBite 사본(`wb`, `mini-*`), 실행 파일
  - 대상 저장소 이름과 시험 이름이 들어 있어 공개된 곳에 올리지 않음
- M1 두 절반의 자세한 결과: 묶음 안의 `15-6/m1-b/RESULT.md`(뒤 절반과 `cc4844fc9` 회귀). 앞 절반은 Seat가 멈춰 RESULT.md가 없고, 집계는 `docs/RESULT-rust-15.md` M1 절에 있음
- 대상 커밋: StackBite는 WorkBite `6091b182a`의 `apps/stackbite/rust`, obsidian은 `1a18dd4`. M1은 WorkBite의 `9b113358a`, `24a1d9dcd`, `6fd8952b0`, `cc4844fc9`, `25619589f`, `1e0d898b0`, `069c907b8`, `88e9b4968`

## 16단계로 넘긴 것

`docs/RESULT-rust-15.md` 끝의 표. 15단계에서 새로 나온 것 가운데 큰 것은 M1의 시험 선택 빈틈 둘이다.

- 지운 함수와 나가는 엣지만 바뀐 함수가 출발점에 없음(`24a1d9dcd`, 진짜 놓침 35)
- 시험 파일만 바뀐 커밋에서 시험을 하나도 고르지 않음(`069c907b8`, 놓침 3)

둘 다 판정이 `select`로 나와, 놓쳤다는 신호가 없다.

## Windows PC에 남은 것

- 측정 폴더 `C:/Users/user/source/WorkStackBite-merge/repo-atlas-20261127/runs/15-6/` 아래 `target` 폴더들(m1-b 하나만 32.6 GiB)과 `wb` 사본. 지우지 않았음. VM에서 결과를 확인한 뒤 정리
- worktree `wt15-1`~`wt15-5`, `wt15-int`와 브랜치 `s15-1`~`s15-5`(모두 `s15`에 합쳐짐)
