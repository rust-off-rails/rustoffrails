# Upstream

This is a fork of [rust-off-rails/rustoffrails](https://github.com/rust-off-rails/rustoffrails), taken at 0.7.8 (2026-12-22) and maintained on its own since: rules, template, parts, plugin and releases all come from here. The `.offrails/` directory, the `offrails` command and the plugin name stay the same, so apps made with upstream upgrade in place.

Upstream is worth watching for two things: security fixes, and dependency updates to `template/app/`. Nothing is merged automatically.

```sh
git remote add upstream https://github.com/rust-off-rails/rustoffrails.git    # once
git fetch upstream --no-tags                                                  # its v* tags would collide with ours
git log --oneline HEAD..upstream/main                                         # what's new
git log -p HEAD..upstream/main -- CHANGELOG.md                                # why, with its migration steps
```

Take a change with `git cherry-pick -x <commit>` (the message then names its source), on a branch, with the same checks as any other change ([CONTRIBUTING](CONTRIBUTING.md)). A security fix is looked at when it's found, even if the answer is that it doesn't apply; say which in `CHANGELOG.md`.

**Parts** (`template/parts/`) started as [rust-off-rails/samples](https://github.com/rust-off-rails/samples) at the commit in `template/parts/SOURCE`. To see what changed there since: clone it and `git diff <that commit> main -- samples/<name>`, then port what applies, with its tests.

The licenses (MIT or Apache-2.0) and their copyright notices stay.
