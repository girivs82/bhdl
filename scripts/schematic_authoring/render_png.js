// Render each SVG given on the command line to a PNG beside it.
const { chromium } = require('playwright');
const fs = require('fs');
(async () => {
  const browser = await chromium.launch();
  for (const file of process.argv.slice(2)) {
    const page = await browser.newPage({ viewport: { width: 1800, height: 1100 }, deviceScaleFactor: 2 });
    await page.setContent('<body style="margin:0;background:#fff">' + fs.readFileSync(file, 'utf8') + '</body>');
    await (await page.$('svg')).screenshot({ path: file.replace(/\.svg$/, '.png') });
    await page.close();
    console.log('  ' + file.replace(/\.svg$/, '.png'));
  }
  await browser.close();
})();
