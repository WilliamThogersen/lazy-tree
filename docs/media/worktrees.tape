Output docs/media/worktrees.gif
Set Shell bash
Set FontSize 15
Set Width 1240
Set Height 660
Set Padding 24
Set Theme "Catppuccin Mocha"
Set TypingSpeed 35ms
Hide
Type 'cd "$LAZY_TREE_DEMO/shop" && export PS1="\[\e[1;35m\]shop\[\e[0m\] $ " && clear'
Enter
Show
Sleep 600ms
Type "git worktree add -q ../feature-b -b feature-b && lazy-tree ddev apply ../feature-b"
Enter
Sleep 6s
Type "git worktree add -q ../feature-c -b feature-c && lazy-tree ddev apply ../feature-c"
Enter
Sleep 6s
Type "clear && lazy-tree status"
Enter
Sleep 3s
Type "docker stats --no-stream --format 'table {{.Name}}\t{{.MemUsage}}\t{{.CPUPerc}}' lt-shop-feature-b-db lt-shop-feature-c-db"
Enter
Sleep 6s
