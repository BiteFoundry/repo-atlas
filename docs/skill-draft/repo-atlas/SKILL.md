---
name: repo-atlas
description: "Repo Atlas MCP 서버(atlas_* 도구 10개)로 코드베이스의 호출 그래프를 탐색하고, 리팩터링 후보 선정·영향 범위 파악·전후 검증을 한다. 같은 데이터로 오프라인 단일 HTML 지도도 만든다. Use for /repo-atlas, '영향 범위 알려줘', '리팩터링 후보', '호출자 찾아줘', 'repo 지도 만들어줘', 'codebase map'."
---

# Repo Atlas

`repo-atlas build`가 만든 atlas-data(정적 호출 그래프 스냅샷 하나)를 MCP 도구로 읽는다. 도구는 모두 읽기 전용이고, 인자는 MCP `tools/list`, 답의 형식은 `docs/DATA-SCHEMA.md` 12~17장에 있다. 여기에는 순서와 해석만 적는다.

## MCP 서버 띄우기

```
repo-atlas mcp atlas-data.json --report report.json                                        # 데이터 하나
repo-atlas mcp atlas-data.json --delta delta.json --coverage cov.json --metrics met.json   # 사이드카와 함께
repo-atlas mcp --data base=base.json --data head=head.json                                 # 여러 스냅샷
```

- 사이드카: `--delta`는 `repo-atlas update`가 만든 개인 작업 공간, `--coverage`는 `ingest-coverage`, `--metrics`는 `ingest-profile`과 `ingest-history`의 출력. 파일이 바뀌면 다음 호출부터 다시 읽음
- `--data NAME=PATH`를 되풀이하면 도구의 `snapshot` 인자로 슬롯을 고름(없으면 첫 슬롯). 사이드카는 첫 슬롯에만 적용됨

## 리팩터링 순서

1. 후보 선정: `atlas_hotspots`, `atlas_smells`. `atlas_smells`는 `kind`와 `scope_prefix`로 좁혀서 부른다
2. 영향·계약·테스트 파악: `atlas_impact`(`target`, `change`)는 기본 `section: "summary"`의 `counts`와 `risk`를 먼저 보고, 필요한 `section`만 `nextOffset`을 따라 넘긴다. 함수 레코드는 `atlas_symbol`, 타입·필드·전역·매크로를 쓰는 함수는 `atlas_refs`, 다시 돌릴 테스트는 `atlas_tests_for`
3. 코드 수정
4. 개인 작업 공간 반영(C/C++): `repo-atlas update <base.json> <repo> --out <delta.json>`. 서버를 `mcp --delta <delta.json>`으로 띄워 두었으면 다음 호출부터 답에 반영되고, 답의 `snapshot.overlay.applied`로 확인한다
5. 전후 불변식 검증: CLI `repo-atlas diff-data <base.json> <head.json> --expect refactor`(위반이면 종료 코드 1), 또는 MCP `atlas_graph_diff`에 `expect: "refactor"`. 여러 슬롯 서버에서는 `baseSnapshot`, `headSnapshot`으로 두 슬롯을 비교한다
   - C/C++: head 파일 없이 4의 delta로 바로 비교한다: `repo-atlas diff-data <base.json> --delta <delta.json> --expect refactor`(다른 기준으로 만든 delta면 종료 코드 2)

## 해석 규칙

상세 규칙은 MCP 서버가 `initialize` 답의 `instructions`로 준다. A/B 실측에서 효과가 확인된 세 가지만 적는다.

1. 호출자와 참조 목록은 언제나 **하한(lower bound)**이다. 빈 결과를 "쓰이지 않음"으로 단정하지 않는다
2. `conf: "inferred"`나 `via: "mono"`인 엣지를 직접 호출로 다루지 않는다. 직접 호출자를 묻는 질문에는 `atlas_trace`에 `direct_only: true`를 준다
3. `via: "macro:<name>"` 호출은 매크로 전개 안에 있어 텍스트 검색에 잡히지 않는다. 최종 답이나 편집 전에 핵심 지점만 한두 번 `grep`이나 소스로 교차 확인한다

## 오프라인 HTML 지도

```
repo-atlas build <repo> --out atlas-data.json --report report.json   # 색인
repo-atlas validate atlas-data.json                                  # 검사. 오류가 있으면 종료 코드 1
repo-atlas pack atlas-data.json --out repo-atlas.html                # 네트워크 없이 열리는 HTML 한 파일
repo-atlas tui atlas-data.json                                       # 터미널에서 보기
```
