# Maintainers

ZapTide is maintained by the `@luminusOS/zaptide-maintainers` GitHub team, which
holds the repository `maintain` role and code ownership in
[.github/CODEOWNERS](.github/CODEOWNERS).

## Active maintainers

| Handle | Role | Focus |
| --- | --- | --- |
| [@leandromqrs](https://github.com/leandromqrs) | Founder, repository admin | Architecture, UI, releases |

## Emeritus

Former maintainers who have stepped back from active maintenance are listed here.

*None yet.*

## Responsibilities

Maintainers keep the project healthy day to day:

- Triage issues, ask for reproducers, and close duplicates or stale reports.
- Review pull requests for correctness, regressions, GTK4 and libadwaita fit,
  translations, and test coverage.
- Approve and squash-merge pull requests once `fmt`, `check`, and review threads
  are green.
- Keep documentation, changelogs, and the Luminus wiki pages in sync with user
  visible changes.

Cutting release tags and publishing packages stays with repository
administrators. See [PACKAGING.md](PACKAGING.md#releases) for the release
procedure.

## Review and merge rules

Pull requests against `main` require passing `fmt` and `check` workflows,
resolved review conversations, and one approval from a member of
`@luminusOS/zaptide-maintainers` who did not open the pull request.

Any maintainer other than the author can approve and squash-merge a pull
request, including changes opened by the project founder or another maintainer.
Repository administrators keep a pull-request bypass on the review rule so work
does not stall when only one maintainer is around. CI checks, linear history,
and protection against force-pushes remain enforced for everyone.

Live GitHub ruleset definitions and administrator instructions are documented in
[.github/MAINTAINERS.md](.github/MAINTAINERS.md).

## Becoming a maintainer

ZapTide welcomes co-maintainers. You do not need to cover the entire codebase;
helping consistently in one area (GTK4/libadwaita UI, Rust and `whatsapp-rust`
backend, mobile and Phosh layouts, packaging, or issue triage) is plenty.

1. Contribute regularly through pull requests, code reviews, or issue triage.
   Thoughtful reviews and reliable bug reproductions carry as much weight as
   code patches.
2. Express interest by commenting on the open maintainer search issue (or
   opening an issue) with the areas you would like to help maintain.
3. Work alongside existing maintainers for a short trial period reviewing pull
   requests and triaging issues.
4. Once existing maintainers agree, you are added to
   `@luminusOS/zaptide-maintainers` with the `maintain` role and listed in this
   file through a pull request.

## Stepping down

Maintainers can step down at any time with no obligation to explain why. Open a
pull request (or ask another maintainer) to move your handle to Emeritus and
remove your account from `@luminusOS/zaptide-maintainers`.

If a maintainer has been inactive and unreachable for several months, the
remaining maintainers may move their handle to Emeritus after a polite check-in.
Emeritus maintainers are always welcome to return.
