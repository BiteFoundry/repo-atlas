# Repo Atlas 목업

Rust 저장소의 외부 커맨드별 E2E 경로, 촌수, 커밋별 diff와 영향 범위를 오프라인 HTML 하나로 보여 주는 지도의 목업. 데이터는 가상의 저장소 strata.

## 만들기

```
node scripts/validate.mjs fixtures/strata/atlas-data.json
node scripts/pack.mjs fixtures/strata/atlas-data.json     # repo-atlas.html 생성
node scripts/golden.mjs --check                           # 엔진 결과가 정답 파일과 같은지 확인
```

- Node 18 이상. 외부 패키지 없음
- `--out <파일>`: 출력 경로. 기본은 `repo-atlas.html`
- `--encoding json`: 데이터를 압축 없이 넣음 (디버깅용)
- `validate.mjs --format json`: 검사 결과를 JSON으로 출력 (CI용)

## 정답 파일

- `viewer/engine.js`가 계산(촌수, diff, 영향 범위, 테스트 선택, 검색)의 기준 구현. 뷰어와 `golden.mjs`가 같은 파일을 씀
- `node scripts/golden.mjs`: `fixtures/<이름>/golden/` 아래 정답 파일을 새로 씀. 엔진 동작을 일부러 바꿨을 때만 돌리고, 바뀐 정답은 diff로 확인한 뒤 커밋
- `node scripts/golden.mjs --check`: 다시 계산해 정답 파일, `fixtures/hash/cases.json`, `fixtures/validate/cases.json`과 비교
- `node scripts/make-validate-cases.mjs`: 검사 코드별 망가진 데이터 사례를 다시 만듦
- `node scripts/rehash.mjs <파일>`: 해시 규칙을 바꾼 뒤 데이터의 해시를 다시 계산

## 폴더

| 경로 | 내용 |
|---|---|
| `viewer/template.html` | 뷰어. 저장소 데이터 없음 |
| `viewer/engine.js` | 계산 엔진. DOM 없음 |
| `fixtures/strata/` | 예시 데이터 (가상), 검색 질문, 정답 파일 |
| `fixtures/hash/`, `fixtures/validate/` | 해시 정규화 사례, 검사 코드별 사례 |
| `scripts/pack.mjs` | 검사 후 템플릿, 데이터, dagre, 글꼴을 한 파일로 묶음 |
| `scripts/validate.mjs` | 데이터 검사 |
| `scripts/lib/hash.mjs` | 함수 본문 해시 (추출 파이프라인과 공유) |
| `scripts/golden.mjs` | 정답 파일 생성과 확인 |
| `vendor/` | dagre 0.8.5 (MIT), JetBrains Mono, Space Grotesk 라틴 글꼴 (OFL-1.1) |
| `docs/DATA-SCHEMA.md` | 데이터 형식 |
| `docs/BUILD-GUIDE.md` | 실제 저장소로 만드는 방법 |
| `docs/AGENT-PROMPT.md` | 다른 에이전트에게 줄 프롬프트 |
| `docs/skill-draft/` | 스킬 초안 |
| `docs/PLAN-rust-1-2.md` | Rust 전환 1, 2단계 계획 |
| `legacy/` | 분리 전 목업 (참고용) |

## 템플릿을 고치면서 보기

템플릿은 파일로 바로 열면 데이터가 없다는 안내만 나온다. http로 띄우면 데이터를 따로 읽는다.

```
python3 -m http.server 8000
# http://localhost:8000/viewer/template.html?data=../fixtures/strata/atlas-data.json
```

이 방식은 dagre와 글꼴을 CDN에서 받으므로 인터넷이 필요하다. 오프라인 확인은 패킹한 파일로 한다.
