--------------------------- MODULE ObjectLifecycle ---------------------------
(***************************************************************************)
(* strata의 객체 키 하나가 리더와 팔로워에서 거치는 상태.                  *)
(* 각 노드는 그 키에 대해 값(value), 툼스톤(tomb), 없음(none) 중 하나를    *)
(* 가진다. 복제는 비동기라서 리더가 먼저 바뀌고 팔로워가 뒤따른다.          *)
(***************************************************************************)
EXTENDS Naturals

VARIABLES leader, follower

vars == <<leader, follower>>

Vals == {"none", "value", "tomb"}

\* TLC 설정 (SPEC.cfg와 같음)
\* INVARIANT TypeOK
\* INVARIANT NoResurrection

TypeOK == leader \in Vals /\ follower \in Vals

Init == leader = "none" /\ follower = "none"

\* 클라이언트가 새 키를 쓴다. 리더의 WAL과 memtable에만 먼저 남는다.
Put == /\ leader = "none" /\ follower = "none"
       /\ leader' = "value"
       /\ UNCHANGED follower

\* 리더의 복제 루프가 레코드(값이나 툼스톤)를 팔로워에 보낸다.
Replicate == /\ leader /= follower
             /\ leader /= "none"
             /\ follower' = leader
             /\ UNCHANGED leader

\* 삭제는 값을 지우지 않고 툼스톤을 쓴다.
Delete == /\ leader = "value" /\ follower = "value"
          /\ leader' = "tomb"
          /\ UNCHANGED follower

(* 컴팩션이 유예 기간이 지난 툼스톤을 버린다. 팔로워가 툼스톤을 아직  *)
(* 받지 못했는지는 보지 않는다.                                           *)
Purge == /\ leader = "tomb"
         /\ leader' = "none"
         /\ follower' = IF follower = "tomb" THEN "none" ELSE follower

\* 안티엔트로피 복구: 리더에 없는 값을 팔로워에서 다시 가져온다.
Repair == /\ leader = "none" /\ follower = "value"
          /\ leader' = "value"
          /\ UNCHANGED follower

\* 복제 전에 리더가 죽어 fsync하지 않은 쓰기를 잃는다.
Crash == /\ leader = "value" /\ follower = "none"
         /\ leader' = "none"
         /\ UNCHANGED follower

\* 수명(TTL)이 지난 키를 만료시킨다. 삭제와 같은 두 상태 사이를 지나지만 다른 action이다.
Expire == /\ leader = "value" /\ follower = "value"
          /\ leader' = "tomb"
          /\ UNCHANGED follower

Next == Put \/ Replicate \/ Delete \/ Purge \/ Repair \/ Crash \/ Expire

Spec == Init /\ [][Next]_vars

\* 지운 키가 팔로워에만 남아 있으면 복구나 읽기로 되살아난다.
NoResurrection == ~(leader = "none" /\ follower = "value")
================================================================================
