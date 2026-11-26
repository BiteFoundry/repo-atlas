# ObjectLifecycle 검사 결과

- 모델: SPEC.tla, 설정은 SPEC.tla 머리의 INVARIANT 두 줄
- TLC: 상태 6개, 전이 8개, 깊이 5
- 결과: NoResurrection 위반 1건

## 버그 경로

삭제한 키의 툼스톤이 팔로워에 복제되기 전에 리더의 컴팩션이 툼스톤을 버리면, 팔로워에만 옛 값이 남는다. 이 상태에서 Repair가 돌면 지운 값이 리더로 되살아난다.

```
Error: Invariant NoResurrection is violated.
Error: The behavior up to this point is:
State 1: <Initial predicate>
/\ follower = "none"
/\ leader = "none"

State 2: <Put line 24, col 8 to line 26, col 28 of module ObjectLifecycle>
/\ follower = "none"
/\ leader = "value"

State 3: <Replicate line 29, col 14 to line 32, col 32 of module ObjectLifecycle>
/\ follower = "value"
/\ leader = "value"

State 4: <Delete line 35, col 11 to line 37, col 31 of module ObjectLifecycle>
/\ follower = "value"
/\ leader = "tomb"

State 5: <Purge line 41, col 10 to line 43, col 70 of module ObjectLifecycle>
/\ follower = "value"
/\ leader = "none"
```

## 고칠 곳

Purge는 툼스톤이 모든 팔로워에 복제된 뒤에만 버려야 한다. 코드에서는 Tombstone::purge가 유예 기간만 본다.
