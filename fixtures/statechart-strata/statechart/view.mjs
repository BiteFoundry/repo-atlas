// chart.mmd의 라벨(읽는 사람의 말)을 TLA+ action 이름으로 되돌린다. repo-atlas는 이 파일을 읽지 않는다.
const ACTION = { '새로 쓰기': 'Put', '복제': 'Replicate', '삭제': 'Delete', '컴팩션': 'Purge', '복구': 'Repair', '복제 전 장애': 'Crash', '만료': 'Expire' };
export function step(label) { return ACTION[label] ?? null; }
