# Repo Atlas

Rust 저장소의 외부 커맨드별 E2E 경로, 촌수, 커밋별 diff와 영향 범위를 오프라인 HTML 하나로 보여 주는 지도. 지금 데이터는 가상의 저장소 strata.

## 만들기

```
cargo build --release
./target/release/repo-atlas validate fixtures/strata/atlas-data.json
./target/release/repo-atlas pack fixtures/strata/atlas-data.json      # repo-atlas.html 생성
./scripts/check.sh                                                    # CI와 같은 확인 전부
```

- Rust 1.99.1 (`rust-toolchain.toml`이 고정). 정답 파일 확인에 Node 18 이상
- `validate --format json`: 검사 결과를 JSON으로 출력 (CI용). 종료 코드는 0 통과, 1 데이터 오류, 2 사용법이나 파일 문제
- `pack --out <파일>`: 출력 경로. 기본은 현재 폴더의 `repo-atlas.html`
- `pack --encoding json`: 데이터를 압축 없이 넣음 (디버깅용)
- `pack --template viewer/template.html`: 실행 파일 안의 뷰어 대신 저장소의 템플릿과 `engine.js`를 씀. 템플릿을 고친 뒤 다시 빌드하지 않고 확인할 때

뷰어(`viewer/`), dagre, 글꼴은 빌드할 때 실행 파일에 들어간다. 템플릿을 고쳤으면 `cargo build`로 다시 빌드한다.

## 확인 (`scripts/check.sh`)

- `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`
- `cargo test`가 보는 것: 해시 사례(`fixtures/hash`), 검사 코드별 사례(`fixtures/validate`), 커밋 재생 결과(`fixtures/strata/golden/snapshots.json`), CLI 종료 코드와 패킹 결과
- `node scripts/golden.mjs --check`: `viewer/engine.js`의 계산 결과가 정답 파일과 같은지

## 정답 파일

- `viewer/engine.js`가 계산(촌수, diff, 영향 범위, 테스트 선택, 검색)의 기준 구현. 3단계에서 Rust 엔진이 정답과 일치하면 기준이 Rust로 넘어감
- `node scripts/golden.mjs`: `fixtures/<이름>/golden/` 아래 정답 파일을 새로 씀. 엔진 동작을 일부러 바꿨을 때만 돌리고, 바뀐 정답은 diff로 확인한 뒤 커밋
- `node scripts/make-validate-cases.mjs`: 검사 코드별 사례를 다시 만듦. 기대 코드는 이 스크립트에 손으로 적고, `cargo test`가 검사기와 대조
- `node scripts/rehash.mjs <파일>`: 해시 규칙을 바꾼 뒤 데이터의 해시를 다시 계산

## 규모 확인

```
cargo run --release -p atlas-model --example synth -- /tmp/synth.json   # 함수 5.6만, 엣지 20만, 커밋 100 (90MB)
/usr/bin/time -v ./target/release/repo-atlas validate /tmp/synth.json
```

## 폴더

| 경로 | 내용 |
|---|---|
| `crates/atlas-model` | 데이터 형식, 본문 해시, 커밋 재생, 검사 |
| `crates/atlas-cli` | `repo-atlas` 실행 파일: `validate`, `pack` |
| `viewer/template.html` | 뷰어. 저장소 데이터 없음 |
| `viewer/engine.js` | 계산 엔진. DOM 없음 |
| `fixtures/strata/` | 예시 데이터 (가상), 검색 질문, 정답 파일 |
| `fixtures/hash/`, `fixtures/validate/` | 해시 정규화 사례, 검사 코드별 사례 |
| `scripts/lib/hash.mjs` | 함수 본문 해시의 JS 구현 (정답 파일 생성용) |
| `scripts/golden.mjs` | 정답 파일 생성과 확인 |
| `scripts/check.sh` | 확인 명령 묶음 |
| `vendor/` | dagre 0.8.5 (MIT), JetBrains Mono, Space Grotesk 라틴 글꼴 (OFL-1.1) |
| `docs/DATA-SCHEMA.md` | 데이터 형식 |
| `docs/BUILD-GUIDE.md` | 실제 저장소로 만드는 방법 |
| `docs/AGENT-PROMPT.md` | 다른 에이전트에게 줄 프롬프트 |
| `docs/skill-draft/` | 스킬 초안 |
| `docs/PLAN-rust-1-2.md` | Rust 전환 1, 2단계 계획과 결과 |
| `legacy/` | 분리 전 목업 (참고용) |

## 템플릿을 고치면서 보기

템플릿은 파일로 바로 열면 데이터가 없다는 안내만 나온다. http로 띄우면 데이터를 따로 읽는다.

```
python3 -m http.server 8000
# http://localhost:8000/viewer/template.html?data=../fixtures/strata/atlas-data.json
```

이 방식은 dagre와 글꼴을 CDN에서 받으므로 인터넷이 필요하다. 오프라인 확인은 패킹한 파일로 한다.
