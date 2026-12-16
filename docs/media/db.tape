Output docs/media/db.gif
Set Shell bash
Set FontSize 18
Set Width 1240
Set Height 470
Set Padding 24
Set WindowBar Colorful
Set Theme "Catppuccin Mocha"
Set TypingSpeed 22ms
Set CursorBlink false
Set Framerate 20
Hide
Type `cd "$LAZY_TREE_DEMO/feature-a" && export PS1="\[\e[1;32m\]\W\[\e[0m\] $ " TIMEFORMAT=$'\e[1;32mdone in %Rs\e[0m' && clear`
Enter
Sleep 500ms
Show
Sleep 500ms
Type `lazy-tree db cli -e "ALTER TABLE product ADD badge VARCHAR(20)"`
Sleep 250ms
Enter
Sleep 1500ms
Type `lazy-tree db cli -e "SHOW COLUMNS FROM product LIKE 'badge'"`
Sleep 250ms
Enter
Sleep 2500ms
Type "cd ../feature-b"
Sleep 250ms
Enter
Sleep 500ms
Type `lazy-tree db cli -e "SHOW COLUMNS FROM product LIKE 'badge'"`
Sleep 250ms
Enter
Sleep 2500ms
Type "cd ../feature-a"
Sleep 250ms
Enter
Sleep 500ms
Type "time lazy-tree db reclone"
Sleep 250ms
Enter
Sleep 2500ms
Type `lazy-tree db cli -e "SHOW COLUMNS FROM product LIKE 'badge'"`
Sleep 250ms
Enter
Sleep 5s
