# legacy

분리 전 목업. 참고용으로만 둔다. 여기 있는 `pack-offline.mjs`는 `vendor/`를 같은 폴더에서 찾기 때문에 이 위치에서는 동작하지 않는다.

- `index-before-diff.html`: 커밋 히스토리, diff 추가 전 목업 원본
- `index-inline-data.html`: 데이터가 JS에 박혀 있던 마지막 목업 원본
- `repo-atlas-inline-data.html`: 위 원본을 패킹한 오프라인 파일. 분리 후 화면 비교의 기준으로 썼다
- `pack-offline.mjs`: 분리 전 패킹 스크립트
- `migrate-inline-data.mjs`: 박혀 있던 데이터를 `data/strata.atlas.json`으로 옮길 때 한 번 쓴 변환 스크립트
