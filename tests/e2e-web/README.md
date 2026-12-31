# Web console tests

Playwright checks that build the real binary with cargo, start it on a free
loopback port, and use it in Chromium, Firefox and WebKit.

    cd tests/e2e-web
    npm ci
    npm run install:browsers
    npm test

Set `ATTO_E2E_BROWSERS=chromium` to run one engine. A test marked `todo` records
a known bug: it runs and is reported, and does not fail the suite.
