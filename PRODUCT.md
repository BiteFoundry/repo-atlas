# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Rust 및 C/C++ 코드베이스를 분석·리뷰·리팩터링하는 개발자(PR 리뷰어, 신규 기여자, 코드베이스 유지보수자). 로컬 브라우저에서 오프라인 단일 HTML 파일을 직접 열거나 Tauri 데스크톱 앱(`repo-atlas-desktop`)으로 아틀라스를 열어 커맨드 진입점에서 내부 함수까지의 호출 흐름과 커밋 영향 범위를 파악한다.

## Product Purpose

Repo Atlas는 저장소의 외부 커맨드(HTTP/gRPC/CLI 등 진입점)에서 내부 함수까지의 정적 호출 지도(그래프 지도·호출 트리), 커밋 간 변경 영향 범위와 선택 테스트 판정(영향 범위 뷰), 선택적 TLA+ 상태 차트 매핑을 한 화면에 통합 제공한다. 성공은 개발자가 서버·IDE 플러그인 없이 HTML 파일 하나를 열어 몇 번의 클릭만으로 "이 변경이 어느 커맨드와 테스트에 닿는가", "이 함수까지 어떤 경로로 도달하는가"를 즉시 확인하고 실제 소스 코드까지 대조하는 것이다.

## Positioning

컴파일러 수준(Rust rustc/HIR, C/C++ Clang AST) 정적 추출로 직접 호출뿐 아니라 동적 디스패치·가상 호출·미들웨어·채널/태스크·네트워크 경계와 데이터 결합까지 추적하며, 외부 네트워크 요청이 전혀 없는 단일 오프라인 WebAssembly HTML 파일(`repo-atlas pack`)로 동일한 탐색 경험을 제공한다.

## Operating Context

- `repo-atlas pack`이 `viewer/template.html` + `viewer/dist/{engine.js,app.js,atlas.wasm}` + 내장 글꼴 + 압축 데이터를 묶어 단일 오프라인 HTML을 생성한다.
- Tauri 데스크톱 앱(`desktop/`)은 `desktop/src/open.html`에서 JSON/HTML 파일을 열거나 드래그앤드롭 받은 뒤, 동일한 packed HTML 뷰어를 내장 웹뷰(WebKitGTK/WKWebView/WebView2)로 서빙한다.
- CLI/TUI(`repo-atlas tui`)는 `#v=<view>&c=<command>&f=<function>&b=<base>&h=<head>` URL 해시로 뷰어를 특정 커밋 비교·커맨드·함수로 바로 연다.
- 단일 커밋 저장소(히스토리 없음)와 멀티 커밋 저장소(히스토리·영향 범위 탭 활성)를 모두 지원하며, 상태 차트 데이터가 있는 저장소에서는 상태 차트 탭이 동적으로 추가된다.
- UI 언어는 한국어와 영어(KO / EN) 실시간 토글을 지원하며, 라이트/다크 테마를 사용자가 직접 전환할 수 있어야 한다.

## Capabilities and Constraints

- **완전 오프라인 단일 파일 제약**: `crates/atlas-pack/src/lib.rs`는 외부 `http://`·`https://` 스크립트/링크/이미지가 남으면 오류로 실패한다. 글꼴은 `vendor/fonts/`의 WOFF2를 base64 인라인하며, 변경 시 `scripts/third-party-notices.mjs`를 갱신해야 한다.
- **패킹 앵커 제약**: `crates/atlas-pack/src/lib.rs`는 `viewer/template.html`의 `<style>\n`, `<header class="top">`, `<script src="dist/engine.js">`, `<script src="dist/app.js">`, `#atlas-wasm`, `#atlas-data` 자리를 기준으로 치환한다.
- **결정적 빌드·CI 제약**: `viewer/dist/{app.js,engine.js,atlas.wasm}`은 `scripts/build-viewer.sh`로 결정적 빌드되어 커밋되어야 하며, `scripts/check.sh`, `node scripts/golden.mjs --check`, `node scripts/third-party-notices.mjs --check`, `scripts/smoke.sh`를 모두 통과해야 한다.
- **대규모 그래프 성능 제약**: 250노드 또는 800엣지 초과 그래프는 `viewer/src/app/mapcanvas.ts`가 2D 캔버스 레이어 캐시로 렌더링하며, CSS 계산 스타일을 `#gprobe`로 읽고 `html[data-theme]` 변경 시 `restyle()`로 즉시 재도색한다.
- **프로브·확장점 호환**: `scripts/click-probe.js`가 참조하는 핵심 셀렉터(`#catalog button.cmd`, `#loadmsg`, `#vt-graph`, `#gsvg .gn`, `#gs-all`)와 `viewer/src/app/chart.tsx`의 동적 탭·범례 주입 지점을 유지하거나 함께 갱신해야 한다.
- **이번 작업 범위**: 단일 HTML 뷰어(`viewer/template.html`, `viewer/src/app/*`, 필요 시 `crates/atlas-pack`·`vendor/fonts/`)와 데스크톱 파일 선택 시작 화면(`desktop/src/open.html`)을 하나의 일관된 인터페이스로 정비한다.

## Brand Commitments

- 제품명: **Repo Atlas**
- UI 언어: 한국어 기본, 상단 토글(`KO / EN`, `localStorage` 저장)로 영문 즉시 전환 지원
- 사용자 확정 구조 제약: Replit Design 스타일의 **캔버스 우선 워크스페이스 구조, 하단 플로팅 캔버스 툴바, 절제된 헤어라인/표면 문법, 최소화된 배지 위계**를 기준으로 삼되, 색상과 타이포그래피는 Repo Atlas 고유의 라이트/다크 체계로 설계한다.

## Evidence on Hand

- 실제 검증 데이터: `fixtures/strata/atlas-data.json` 등 `fixtures/` 하위 아틀라스 데이터, `crates/atlas-pack` 테스트, `scripts/smoke.sh` end-to-end 산출물.
- 현재 번들 글꼴 자산: `vendor/fonts/JetBrainsMono-latin.woff2`, `vendor/fonts/OFL.txt`.
- 존재하지 않는 자료(생성·날조 금지): 외부 고객 로고, 마케팅 추천사, 허구 통계 수치.

## Product Principles

1. **그래프와 코드가 주인공이다**: 상단 크롬·히스토리·도구 모음은 최소 면적으로 접고 정돈해, 콜 그래프 캔버스와 소스 코드 판독 영역에 화면을 양보한다.
2. **구조적 신호만 선명하게 남긴다**: 장식용 배지와 중복 테두리를 덜어내고, 커밋 변경(추가/수정/삭제), 비동기·간접 경계, 선택 함수의 상류/하류 경로 같은 엔지니어링 신호만 즉시 식별되게 만든다.
3. **고밀도·고속·무의존 탐색을 지킨다**: 외부 네트워크 없이 수백~수천 함수 규모의 저장소에서도 줌/팬, 노드 선택, 테마 전환이 즉각 반응해야 한다.
4. **단일 HTML과 데스크톱이 한 도구처럼 느껴져야 한다**: `repo-atlas pack` 산출물과 `desktop/src/open.html` 시작 화면이 동일한 조형 문법과 용어를 공유한다.
