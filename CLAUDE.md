# Claude Code 안내

@AGENTS.md

## Claude에게 덧붙이는 것

- 답변은 한국어로 한다.
- 커밋 메시지 끝에는 `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`을 붙인다.
- 커밋·푸시·릴리스는 사용자가 요청할 때만 한다. 릴리스 전 세 축 점검과 승인은 `AGENTS.md`의 릴리스 절차를 따른다.
- 웹 페이지 읽기는 `/browse` 스킬을 쓴다. 사이트가 막거나 권한이 거부되면 우회하지 않고 사용자에게 내용을 부탁한다.
- 개인 작업 환경 메모(계정, 시험용 VM, 사용 환경)는 git에 올라가지 않는 `CLAUDE.local.md`에 있다. 그런 내용은 이 파일이나
  `AGENTS.md`에 쓰지 않는다(공개 저장소).
