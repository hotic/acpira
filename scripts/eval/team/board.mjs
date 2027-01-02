// One SQLite file per checkout. Task ownership and the event are committed together, even for concurrent claims.
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';

const [actor, action, task, ...words] = process.argv.slice(2);
const note = words.join(' ');
if (!['lead', 'red', 'blue', 'green'].includes(actor) ||
    !['read', 'claim', 'block', 'done', 'post'].includes(action) ||
    (action !== 'read' && !task) || (action === 'post' && !note)) {
  console.error('node board.mjs <lead|red|blue|green> read [after-seq] | claim|block|done <task> [note] | post <person|all> <note>');
  process.exit(2);
}
const db = new DatabaseSync(fileURLToPath(new URL('.board.sqlite', import.meta.url)));
db.exec(`
  PRAGMA busy_timeout=5000;
  CREATE TABLE IF NOT EXISTS tasks (task TEXT PRIMARY KEY, owner TEXT, status TEXT);
  CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY, time INTEGER, actor TEXT, action TEXT, task TEXT, note TEXT);
  BEGIN IMMEDIATE;
`);
try {
  if (action === 'claim') {
    const result = db.prepare('INSERT OR IGNORE INTO tasks VALUES (?,?,?)').run(task, actor, 'active');
    if (!result.changes) throw new Error('Already claimed by ' + db.prepare('SELECT owner FROM tasks WHERE task=?').get(task).owner);
  } else if (action === 'block' || action === 'done') {
    const result = db.prepare("UPDATE tasks SET status=? WHERE task=? AND owner=? AND status!='done'").run(action, task, actor);
    if (!result.changes) throw new Error('Only the current owner can update an open task');
  }
  const after = action === 'read' ? Number(task ?? 0) : 0;
  db.prepare('INSERT INTO events(time,actor,action,task,note) VALUES (?,?,?,?,?)').run(Date.now(), actor, action, task ?? '', note);
  const events = db.prepare("SELECT seq,actor,action,task,note FROM events WHERE action!='read' AND seq>? ORDER BY seq").all(after);
  console.log(JSON.stringify({ tasks: db.prepare('SELECT * FROM tasks').all(), events }));
  db.exec('COMMIT');
} finally {
  db.close();
}
