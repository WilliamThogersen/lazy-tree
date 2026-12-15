Output docs/media/db.gif
Set Shell bash
Set FontSize 15
Set Width 1240
Set Height 620
Set Padding 24
Set Theme "Catppuccin Mocha"
Set TypingSpeed 35ms
Hide
Type 'cd "$LAZY_TREE_DEMO/shop" && export PS1="\[\e[1;35m\]shop\[\e[0m\] $ " && clear'
Enter
Show
Sleep 600ms
Type `lazy-tree db -C ../feature-b cli -e "ALTER TABLE product ADD COLUMN badge VARCHAR(20)"`
Enter
Sleep 2s
Type `lazy-tree db -C ../feature-b cli -e "SELECT COUNT(*) AS badge_column FROM information_schema.columns WHERE table_name = 'product' AND column_name = 'badge'"`
Enter
Sleep 2s
Type `lazy-tree db -C ../feature-c cli -e "SELECT COUNT(*) AS badge_column FROM information_schema.columns WHERE table_name = 'product' AND column_name = 'badge'"`
Enter
Sleep 2s
Type "lazy-tree db -C ../feature-b reclone"
Enter
Sleep 5s
Type `lazy-tree db -C ../feature-b cli -e "SELECT COUNT(*) AS badge_column FROM information_schema.columns WHERE table_name = 'product' AND column_name = 'badge'"`
Enter
Sleep 3s
