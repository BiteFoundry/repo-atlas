# Repo Atlas 목업

Rust 저장소의 외부 커맨드별 E2E 경로, 촌수, 커밋별 diff와 영향 범위를 오프라인 HTML 하나로 보여 주는 지도의 목업. 데이터는 가상의 저장소 strata.

## 만들기

```
node scripts/validate.mjs data/strata.atlas.json
node scripts/pack.mjs data/strata.atlas.json            # repo-atlas.html 생성
```

- Node 18 이상. 외부 패키지 없음
- `--out <파일>`: 출력 경로. 기본은 `repo-atlas.html`
- `--encoding json`: 데이터를 압축 없이 넣음 (디버깅용)

## 폴더

| 경로 | 내용 |
|---|---|
| `viewer/template.html` | 뷰어. 저장소 데이터 없음 |
| `data/strata.atlas.json` | 예시 데이터 (가상) |
| `scripts/pack.mjs` | 검사 후 템플릿, 데이터, dagre, 글꼴을 한 파일로 묶음 |
| `scripts/validate.mjs` | 데이터 검사 |
| `scripts/lib/hash.mjs` | 함수 본문 해시 (추출 파이프라인과 공유) |
| `vendor/` | dagre 0.8.5 (MIT), JetBrains Mono, Space Grotesk 라틴 글꼴 (OFL-1.1) |
| `docs/DATA-SCHEMA.md` | 데이터 형식 |
| `docs/BUILD-GUIDE.md` | 실제 저장소로 만드는 방법 |
| `docs/AGENT-PROMPT.md` | 다른 에이전트에게 줄 프롬프트 |
| `docs/skill-draft/` | 스킬 초안 |
| `legacy/` | 분리 전 목업 (참고용) |

## 템플릿을 고치면서 보기

템플릿은 파일로 바로 열면 데이터가 없다는 안내만 나온다. http로 띄우면 데이터를 따로 읽는다.

```
python3 -m http.server 8000
# http://localhost:8000/viewer/template.html?data=../data/strata.atlas.json
```

이 방식은 dagre와 글꼴을 CDN에서 받으므로 인터넷이 필요하다. 오프라인 확인은 패킹한 파일로 한다.
