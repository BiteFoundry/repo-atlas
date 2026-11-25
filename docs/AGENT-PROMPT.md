# 작업: Rust 저장소 지도(Repo Atlas)를 오프라인 단일 HTML로 만들기

## 목표
{REPO_PATH}에 있는 Rust 저장소를 사람이 읽는 지도로 만든다. 결과물은 네트워크 없이 열리는 HTML 파일 하나다. 첨부한 목업 repo-atlas.html이 화면과 상호작용의 기준이다. 목업은 가상 데이터로 만들었고, 이번에는 실제 저장소에서 추출한 데이터로 같은 수준의 화면을 만든다. 제작 방법은 첨부한 BUILD-GUIDE.md를 따른다.

## 입력
- 저장소: {REPO_PATH}, 커밋 {COMMIT}. `cargo check --all-targets`가 통과하는 상태
- 사용 프레임워크: {FRAMEWORKS} (예: axum, tonic, clap)
- statechart 산출물: {STATECHART_DIR} (pstack statechart 스킬의 .tla, view.mjs, graph.dot, chart.mmd, report.md)
- 검증 질문 세트: {QUESTIONS_FILE} (질문과 정답 함수 위치)
- 첨부: repo-atlas.html(목업), BUILD-GUIDE.md(제작 가이드), DATA-SCHEMA.md(데이터 형식), viewer/(template.html, engine.js), scripts/(pack.mjs, validate.mjs, lib/hash.mjs), vendor/

## 산출물
1. {OUT}/repo-atlas.html: 오프라인 단일 파일
2. {OUT}/atlas-data.json: HTML에 넣기 전 데이터. DATA-SCHEMA.md 형식(repo-atlas/1)을 따르고 `node scripts/validate.mjs`를 오류 없이 통과해야 한다
3. {OUT}/build/: 데이터를 다시 만드는 스크립트와 실행 방법(README.md)
4. {OUT}/trace.json: statechart action과 구현 함수 매핑
5. {OUT}/REPORT.md: 검증 결과

## 데이터 규칙
- 호출 엣지는 rust-analyzer의 SCIP 인덱스로 만든다. 함수 이름만 보고 추측한 엣지는 넣지 않는다. 타입으로 확정하지 못한 엣지에는 conf: "inferred"를 붙이고 화면에서 점선으로 그린다.
- 엣지 종류는 다음 여섯 가지다.
  - call: 일반 호출
  - mw: 미들웨어
  - dyn: trait 객체나 제네릭 호출. 구현체 전부로 넓힌다
  - chan: 채널 send에서 recv 루프로
  - spawn: tokio::spawn 같은 별도 태스크
  - net: 같은 저장소 안의 클라이언트 호출에서 서버 핸들러로
- 호출이 if나 match 분기 안에 있으면 조건을 사람 말로 바꿔 [ ] 안에 라벨로 단다.
- 외부 커맨드는 사용자가 프로세스 밖에서 부를 수 있는 것 전부다. HTTP 라우트, gRPC 메서드, CLI 서브커맨드, FFI export가 해당한다. 주기 작업 같은 내부 트리거는 별도 그룹으로 둔다. 커맨드마다 등록 위치(파일:줄)를 단다.
- 촌수는 커맨드 핸들러를 1촌으로 두고, 커맨드에서 함수까지 가장 짧은 경로의 단계 수로 정한다. 길이가 같으면 chan, spawn, net을 덜 건너는 경로를 고른다. 경로가 chan, spawn, net을 한 번이라도 건너면 "간접"으로 표시한다.
- 호출자가 많은 공통 유틸 함수는 hub로 표시하고 숨길 수 있게 한다. 기준값을 REPORT.md에 적는다.
- 모든 함수에 한국어 요약 한두 문장과 예상 질문 2~3개(한/영)를 단다. 코드에 없는 동작은 쓰지 않는다.
- statechart는 TLA+ action 이름을 조인 키로 쓴다. action마다 구현 함수를 찾아 trace.json에 남긴다. 확신이 없는 매핑은 표시하고 REPORT.md에 목록으로 남긴다.

## 화면 (목업과 같은 수준)
- 뷰어는 새로 짜지 않는다. 첨부한 viewer/template.html에 데이터를 넣어 `node scripts/pack.mjs`로 만든다. 템플릿을 고쳐야 하면 고친 이유를 REPORT.md에 적는다
- 함수 본문 해시는 scripts/lib/hash.mjs의 bodyHash를 그대로 쓴다
- 왼쪽: 커맨드 목록. 그룹, 필터, 도달 함수 수, 최대 촌수
- 가운데 탭 세 개
  - 그래프 지도: 위에서 아래로 흐르는 계층 배치, crate별 영역, 엣지 종류별 선 모양, 선택한 함수로 오는 경로와 그 함수가 부르는 쪽 강조, 커맨드 노드의 촌수 배지, 미니맵, 드래그 이동과 휠 확대, 커맨드 범위와 전체 저장소 전환
  - 호출 트리: 펼침 깊이 조절, 조건 라벨, 중복 등장 시 처음 위치로 이동, 함수마다 [코드] 펼치기
  - 상태 차트: statechart를 같은 그래프 엔진으로 그린다. 전이를 누르면 구현 함수가 그래프 지도에서 강조된다. report.md의 버그 경로를 강조할 수 있다
- 오른쪽: 함수 상세. 요약, 커맨드별 촌수와 직접/간접, 현재 커맨드에서 오는 경로, 호출하는 곳과 대상, 구현하는 전이, 코드
- 위쪽: 질문 검색. 결과마다 가장 가까운 커맨드와 촌수를 보여 주고, 누르면 그 함수로 이동한다
- 첫 화면은 빈 상태가 아니라 실제 커맨드 하나와 함수 하나가 선택된 상태로 연다

## 규모 처리
- 전체 저장소 그래프는 crate, 모듈, 함수 순서로 접고 펼친다. 함수 노드 수천 개를 한 화면에 그리지 않는다.
- 커맨드별 그래프 레이아웃은 빌드 때 좌표를 미리 계산해 넣는다. 도달 함수가 400개를 넘으면 hub를 접고 깊이로 자른다.
- 소스 코드는 gzip과 base64로 넣고, 펼칠 때만 해제한다.

## 오프라인 제약
- 외부 요청은 0건이어야 한다. CDN, Google Fonts, fetch를 쓰지 않는다. 라이브러리와 라틴 글꼴은 인라인하고 한글은 시스템 글꼴 스택을 쓴다.
- 파일 크기 목표는 {SIZE_BUDGET}이다. 넘으면 무엇을 덜어냈는지 REPORT.md에 적는다.

## 진행 순서와 중간 확인
1. 추출과 진입점 탐지를 마치면 진입점 목록, 미해결 호출 통계, 어댑터가 못 찾은 핸들러 후보를 먼저 보여 주고 확인을 받는다.
2. 확인 후 경계 연결, 의미 보강, statechart 연결, 검색 인덱스, 패킹 순서로 진행한다.
3. trace.json 초안이 나오면 확신 없는 매핑 목록을 보여 주고 확인을 받는다.

## 검증 (REPORT.md에 숫자로)
- 진입점: 라우터 정의와 CLI help를 대조한 누락 수
- 호출 엣지: 무작위 50개를 코드에서 직접 확인한 정확도
- 미해결 호출 비율, inferred 엣지 비율
- 질문 세트 top-5 적중률
- 네트워크를 막은 헤드리스 브라우저에서 콘솔 에러 수, 외부 요청 수, 첫 화면 렌더 시간
- 돌리지 못한 검증은 "미실행"으로 적는다. 수치를 추정해서 채우지 않는다.
