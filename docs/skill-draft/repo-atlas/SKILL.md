---
name: repo-atlas
description: "Rust 저장소를 오프라인 단일 HTML 지도로 만든다. 외부 커맨드(HTTP, gRPC, CLI) 목록, 커맨드별 E2E 호출 그래프와 트리, 함수별 촌수, 코드 펼치기, 질문 검색, statechart 연결을 담는다. Use for /repo-atlas, 'repo 지도 만들어줘', 'codebase map', 'E2E 경로 지도'."
---

# Repo Atlas

저장소의 외부 커맨드마다 E2E 경로를 따라갈 수 있는 지도를 HTML 파일 하나로 만든다. 뷰어는 `assets/template.html`을 그대로 쓰고 데이터만 만든다. 데이터 형식은 `references/data-schema.md`, 제작 방법의 근거는 `references/build-guide.md`.

## 입력 확인
시작 전에 다음을 확인하고, 빠진 것이 있으면 사용자에게 묻는다.
- 저장소 경로와 커밋. `cargo check --all-targets`가 통과해야 한다
- 사용 프레임워크 (axum, actix-web, tonic, clap 등)
- statechart 산출물 폴더 (없으면 상태 차트 탭을 빼고 진행)
- 검증 질문 세트 (없으면 20개 초안을 만들어 사용자에게 정답 위치 확인을 받는다)

## 실행
작업 폴더는 저장소 밖에 둔다.

1. 추출: `scripts/extract.sh <repo> <work>`
   rust-analyzer SCIP 인덱스와 tree-sitter 함수 범위로 graph.raw.json을 만든다.
2. 진입점: `node scripts/entrypoints.mjs <work> --frameworks axum,tonic,clap`
   entrypoints.json과 미탐지 후보 목록을 만든다. 여기서 멈추고 사용자에게 목록을 보여 준다.
3. 경계 연결: `node scripts/boundaries.mjs <work>`
   chan, spawn, net 엣지와 hub 판정을 더한다. 결과를 훑어 잘못 이어진 경계를 고친다.
4. 의미 보강: `references/enrich-prompts.md`의 프롬프트로 요약, 조건 라벨, 예상 질문을 만든다. 진입점에서 도달하는 함수부터 처리한다.
5. statechart 연결: `node scripts/link-statechart.mjs <work> <statechart-dir>`
   action 이름으로 후보 함수를 찾아 trace.json 초안을 만든다. 후보가 여럿이거나 없는 action은 코드를 읽고 정한 뒤, 확신 없는 매핑을 사용자에게 보여 준다.
6. 패킹: `node scripts/validate.mjs <work>/atlas-data.json` 후 `node scripts/pack.mjs <work>/atlas-data.json --out <out>/repo-atlas.html`
   검사를 통과한 데이터만 넣는다. 데이터 압축, 라이브러리와 글꼴 인라인을 한다. 레이아웃 좌표 사전 계산은 아직 없다.
7. 검증: `node scripts/verify.mjs <out>/repo-atlas.html --questions <file>`
   네트워크를 막은 헤드리스 브라우저로 렌더링하고, 검색 적중률과 데이터 통계를 REPORT.md로 쓴다.

## 판단이 필요한 일 (스크립트에 맡기지 않는다)
- 진입점 목록이 실제 외부 인터페이스와 맞는지
- 경계 연결(chan, net)이 실제로 같은 흐름인지
- 요약이 코드에 없는 동작을 말하지 않는지
- trace.json 매핑이 맞는지. 확인하려면 statechart의 버그 경로를 실제 코드에서 한 단계씩 재현해 본다

## 규칙
- 호출 엣지를 함수 이름으로 추측해서 만들지 않는다. 확정 못 한 엣지는 inferred로 표시한다.
- 결과 HTML에 외부 요청이 하나라도 있으면 실패다.
- 검증 수치는 실제로 잰 값만 적는다. 못 잰 항목은 "미실행".

## 핸드오프
- repo-atlas.html 경로와 크기
- REPORT.md 요약: 진입점 수, 함수 수, 엣지 종류별 수, inferred 비율, 질문 세트 top-5 적중률, 미실행 검증
- 사람이 확인해야 할 목록: 미탐지 진입점 후보, 확신 없는 trace 매핑
- 다시 만드는 명령
