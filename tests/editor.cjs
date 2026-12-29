// Test-only contenteditable. Run with a private HOME and a nested compositor.
const {app, BrowserWindow} = require('electron');
const fs = require('node:fs');
if (!process.env.XDG_RUNTIME_DIR?.includes('/wispr-test.')) process.exit(2);
app.whenReady().then(async () => {
  const win = new BrowserWindow({width: 450, height: 350});
  const html = `<div id="box" style="white-space:pre-wrap" contenteditable="true"></div><script>window.unexpectedKey = false;
    document.addEventListener("keydown", event => {
      if (["Enter", "Tab", "Backspace"].includes(event.key) || ["Enter", "Tab", "Backspace"].includes(event.code)) window.unexpectedKey = true;
    });
    box.focus()</script>`;
  await win.loadURL('data:text/html,' + encodeURIComponent(html));
  win.focus();
  const page = code => win.webContents.executeJavaScript(code);
  await page('document.querySelector("#box").focus()');
  const pause = () => new Promise(resolve => setTimeout(resolve, 80));
  while (!await page('document.hasFocus()')) await pause();
  fs.writeFileSync(process.env.HOME + '/ready', '1');
  for (let i = 0; i < 100; i++) {
    const text = await page('document.querySelector("#box").innerText');
    if (text.endsWith('example.org') && text.length > 19) {
      const exact = text === 'Dictation! 123. First line Second. First line Second Ω. First line\n\nSecond Ω. dictation https://example.org';
      app.exit(exact && !await page('window.unexpectedKey') ? 0 : 1);
      return;
    }
    await pause();
  }
  console.error("No complete paste pair received. Focus",await page("document.hasFocus()"), "characters",await page("document.querySelector('#box').innerText.length"));
  app.exit(2);
});
