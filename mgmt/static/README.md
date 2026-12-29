# Web admin files

- `*.html` — the pages
- `js/` — scripts; `js/app/` = the app, one file per page, joined into `/app.js` at build time (name order)
- `css/` — stylesheets
- `assets/` — images and other files
- `i18n/` — one JSON file per language (`en`, `vi`, `fa`)
- `novnc/` — vendored noVNC

The browser URLs stay flat (`/app.js`, `/app.css`, `/icons.svg`, `/logo.svg`).
- `swagger/` — vendored Swagger UI (the API page, `/api-docs`) + its page and init script
