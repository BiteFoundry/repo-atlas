# 검색 질문 세트

검색 품질을 재는 질문과 질문마다의 정답 함수. BUILD-GUIDE 2.5와 6장(질문 세트 top-5 적중률)에 씀.

## 지금 세트는 임시

여기 있는 두 파일은 사람이 쓴 것이 아니다. 11단계 11-4 에이전트가 코드와 함수 목록만 읽고, 검색 결과를 보기 전에 썼다(질문 파일을 먼저 커밋하고 그 뒤에 검색을 고침). 파일마다 `"provisional": true`와 `"author": "agent (11-4)"`로 표시해 두었다. 사람이 쓴 검증 질문 세트(BUILD-GUIDE 5장)가 오면 그것으로 바꾸고 다시 잰다.

| 파일 | 데이터 | 질문 | 언어 |
|---|---|---|---|
| `strata.json` | `fixtures/strata/atlas-data.json`의 마지막 스냅샷 | 20 | 한국어 |
| `mdbook.json` | 감시 대상 mdbook(`watch/targets.json`의 고정 커밋 `cca0f834`)을 `repo-atlas build`로 만든 데이터 | 32 | 영어 |

## 형식

```json
{ "about": "…", "provisional": true, "author": "…", "data": { … }, "lang": "ko",
  "questions": [ { "q": "버킷 이름은 어떤 규칙으로 검사해?", "expect": ["validate_name"] } ] }
```

- `expect`는 함수 `id` 목록. 그중 하나가 첫째면 상위 1개 적중, 다섯째 안이면 상위 5개 적중
- 정답이 여럿인 질문(같은 일을 나눠 하는 함수들)은 모두 적음

## 재기

```sh
node watch/questions/eval.mjs watch/questions/strata.json fixtures/strata/atlas-data.json
node watch/questions/eval.mjs watch/questions/mdbook.json <mdbook 데이터> [--engine <다른 viewer/dist/engine.js>] [--json <결과.json>]
```

- 엔진은 기본으로 `viewer/dist/engine.js`(WebAssembly). `--engine`으로 다른 빌드의 dist를 주면 두 검색을 견줄 수 있음
- mdbook 데이터는 저장소에 넣지 않는다. 고정 커밋을 받아 `repo-atlas build <폴더> --name mdbook`으로 만든다(BUILD-GUIDE 7장의 감시가 만드는 `mdbook.json`과 같은 것)
- 줄마다 정답의 순위(없으면 `-`)와 질문, 끝에 상위 1개와 5개 적중 수를 보임
