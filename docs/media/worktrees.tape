Output docs/media/worktrees.gif
Set Shell bash
Set FontSize 18
Set Width 1310
Set Height 410
Set Padding 24
Set WindowBar Colorful
Set Theme "Catppuccin Mocha"
Set TypingSpeed 22ms
Set CursorBlink false
Set Framerate 20
Hide
Type `cd "$LAZY_TREE_DEMO/shop" && export PS1="\[\e[1;32m\]\W\[\e[0m\] $ " TIMEFORMAT=$'\e[1;32mdone in %Rs\e[0m' && clear`
Enter
Sleep 500ms
Show
Sleep 500ms
Type "git worktree add -q ../feature-c -b feature-c && cd ../feature-c"
Sleep 250ms
Enter
Sleep 900ms
Type "time lazy-tree up"
Sleep 250ms
Enter
Sleep 2500ms
Type "lazy-tree status"
Sleep 250ms
Enter
Sleep 6s
