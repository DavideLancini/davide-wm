# tasks: what to try by hand

The app works on its own, with no account; there is no sync yet (see ADR in the README).

1. `davide-wm msg tasks` (or `davide-tasks`): the window opens on "Oggi"; the rail has Oggi, Prossimi, Tutte, Completate, Cestino and the list "Attività".
2. Type `chiama Anna domani alle 18 #casa !!` and Enter: a task due tomorrow 18:00, tag casa, priority medium; the title says where it went. Also try `pagare ogni mese 3 gen`, `palestra ogni lunedì e giovedì`, `riunione tra 2 ore`, `12 gen dentista`, `call Bob next friday at 6pm`.
3. Arrows move the choice, Space (line empty) checks it done, Canc moves it to Cestino; in Cestino Enter restores, Shift+Canc deletes for good.
4. Check a repeating task done: the next one appears with the next date.
5. Tab goes to the details (Titolo, Note, Scadenza `domani 9:30`, Ripeti `ogni settimana`, Priorità, Promemoria `10 min prima`, Tag, Lista); Esc saves and goes back. A wrong date is said and the field stays.
6. Ctrl+N a new task with a form (Ctrl+Shift+N a subtask of the chosen one); Ctrl+F search; Ctrl+L a new list (or the + in the rail), F2 renames the open list, Ctrl+Shift+D deletes it if empty; Ctrl+Up/Down reorder in Tutte and in a list; Ctrl+Tab changes view; the wheel scrolls the list.
7. Reminder: give a task a due time a few minutes ahead and "Promemoria: alla scadenza"; with the window open a notification comes. With no window nothing is sent (no daemon).
8. Files: `ls ~/.local/share/davide-apps/tasks/attivita/` holds one `.ics` per task (`cat` one); `changes` and `log` hold no titles.
9. `./run.sh` with the window open: it comes back on the same view and task.
