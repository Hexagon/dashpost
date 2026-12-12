# dashpost – design och säkerhet

Hur versionslagret, publicerings-API:t och inloggningen fungerar, och vilka risker som finns. Översikt och
installation: [README.md](../README.md).

### Versionsmodell

```
<DASHPOST_ROOT>/   (standard /var/www/dashpost/dashboard, nginx visar den som /dashboard/)
  <namn>                     symlänk -> <namn>@<version>   (aktuell; det /dashboard/<namn>/ visar)
  <namn>@<version>/          en publicerad version, oföränderlig, t.ex. sales@2026-12-12-140545/
  _versions/<namn>.json      versionslistan (läses av versionsväljaren)
  _versions/.lock            lås (tjänsten och lokala publiceringar), aldrig åtkomligt via nginx
  _versions/.staging-*       uppladdning under arbete (samma filsystem, så rename blir atomisk)
  _shared/, index.html       ramverket (bara lokalt via bin/dashpost-publish)
  dashboards.json            listan på startsidan (byggs om efter varje ändring)
```

- **Versions-id** är `ÅÅÅÅ-MM-DD-HHMMSS` i **UTC**, så att sommartidsbyten inte ger dubbletter. Versionsväljaren visar
  lokal tid. Om två publiceringar sker samma sekund får den andra nästa lediga sekund.
- **Varför `<namn>@<version>` och inte `<namn>/v/<version>/`:** sidorna använder relativa länkar
  (`../_shared/dash.js`, `../`, `../_auth/logout`). En äldre version på samma djup fungerar utan att någon HTML
  skrivs om och utan ändring i nginx. `/dashboard/sales@2026-12-12-140545/` är en vanlig URL bakom samma inloggning.
  Allt lagret skriver hamnar på `<root>/<namn>`, `<root>/<namn>@*`, `<root>/_versions/<namn>.json` eller
  `<root>/dashboards.json`, alltså sökvägar som byggs av ett validerat namn. Det är den praktiska motsvarigheten till
  "aldrig utanför `<namn>/`".
- **Atomisk publicering:** uppladdningen packas upp och valideras i `_versions/.staging-…`. Därefter flyttas den med
  `rename` till `<namn>@<version>/`, `_versions/<namn>.json` skrivs (tmp + rename) och pekaren byts (ny symlänk +
  `rename` över den gamla). En läsare ser alltid antingen den gamla eller den nya versionen, aldrig en blandning.
- **Oföränderliga versioner och dedup:** filer som är identiska med föregående version blir hårda länkar
  (`d3.min.js` på 280 kB lagras en gång). Därför får en version **aldrig ändras på plats**. Ny version = ny katalog.
- **Oförändrat innehåll** (samma trädhash som aktuell version) ger ingen ny version. Svaret har då `unchanged: true`.
- **Gallring:** de 20 senaste versionerna sparas per dashboard, den aktuella inräknad (`DASHPOST_KEEP`). Fästa
  versioner (`pin`) sparas utöver dem. Därefter tas de äldsta bort tills dashboarden ryms i sin kvot.
- **Rollback:** `dashpost rollback <namn> <version>` lokalt, eller `dashpost-push --rollback` / `POST …/current` via
  API:t. Bara pekaren och listan ändras, så det går lika bra att flytta framåt igen.
- **Migrering:** en vanlig katalog `<namn>/` (utan versioner) flyttas till `<namn>@<version>/` med noten
  "Innehållet före versionshanteringen". Det görs automatiskt vid första publiceringen, eller för alla på en gång
  med `dashpost migrate`. Ta en backup av lagret först.

`_versions/<namn>.json`:

```json
{
  "id": "sales",
  "current": "2026-12-19-085512",
  "versions": [
    {"id": "2026-12-19-085512", "published": "2026-12-19T08:55:12Z", "updated": "2026-12-19", "title": "…",
     "by": "sales-routine", "key": "3f9a0c11d2", "files": 11, "bytes": 342383, "tree": "<sha256>",
     "note": "Weekly update", "pinned": false}
  ]
}
```

`by` är nyckelns namn, `lokal` (bin/dashpost-publish) eller `migrering`. `key` är nyckelns id, som inte är hemligt. Listan är
nyast först.

### Manifest: dashboard.json

Varje version måste ha `index.html` och `dashboard.json`:

| Fält | Krav |
|---|---|
| `id` | samma som dashboardens namn: `a-z`, `0-9`, `-`, högst 63 tecken, inte först `-` |
| `title` | text, 1–120 tecken |
| `description` | text, högst 500 tecken (krävs, får vara tom) |
| `updated` | `ÅÅÅÅ-MM-DD`, datum för datat |
| `source` | valfri text, högst 300 tecken |
| `tags` | valfri lista med högst 10 namn |
| `x-…` | egna fält, valfria |

Okända fält ger fel. Det är medvetet, för att stavfel inte ska gå obemärkt förbi.

### Innehållsregler (samma lokalt och via API:t)

- Bara vanliga filer och kataloger. Symlänkar, hårda länkar, enheter, FIFO o.d. stoppar publiceringen.
- Varje led i sökvägen: börjar med bokstav eller siffra, sedan `A-Z a-z 0-9 . _ -`. Inga `..`, inga absoluta
  sökvägar, inga dolda filer, högst 6 nivåer och 200 tecken. Två filer som bara skiljer sig i versaler godtas inte.
  Lokalt hoppas dolda filer (`.git` …) över, men i ett uppladdat arkiv är de fel.
- Tillåtna filändelser: `html htm css js mjs json svg png webp jpg jpeg gif ico avif csv tsv txt md woff2`.
- All `*.json` måste gå att tolka.
- Gränser: 20 MB uppladdat (komprimerat), 50 MB uppackat, 20 MB per fil, 1000 filer. Kvot: 200 MB per dashboard
  (alla versioner, hårda länkar räknas en gång) och 1 GB för hela lagret. Minst 2 GB ska vara ledigt på disken
  efteråt. Allt kan ändras med `DASHPOST_*` i unit-filen.

### API:t (dashpost serve, `/dashboard/_api/v1`)

Tjänsten `dashpost serve` lyssnar bara på loopback (standard `127.0.0.1:7791`) och vägrar starta på någon annan adress. nginx står
framför med TLS (`deploy/nginx-dashpost.conf`).

| Metod och sökväg | Behörighet | Vad |
|---|---|---|
| `GET /health` | ingen | 204 (för övervakning, avslöjar inget) |
| `GET /whoami` | nyckel | nyckelns id, namn, scope, läge och utgång |
| `GET /client/dashpost-push` | ingen | klientskriptet (inget hemligt i det) |
| `GET /client/dashpost-skill` | ingen | agentskillet (`skills/dashpost/SKILL.md`, inbyggt i binären). Öppet eftersom installationsskript i molnmiljöer inte ser miljöns variabler. |
| `GET /client/<namn>` | nyckel eller session | extra skript från `DASHPOST_CLIENTS_DIR` |
| `GET, POST /keys`, `POST /keys/<id>/revoke` | **bara session** | egna nycklar på webben (se nedan) |
| `GET /d` | nyckel eller session | dashboards som nyckeln får se |
| `GET /d/<namn>/versions` | nyckel (scope) eller session | versionslistan |
| `GET /d/<namn>/versions/<version\|current>/manifest` | nyckel (scope) eller session | versionens dashboard.json |
| `GET /d/<namn>/versions/<version\|current>/archive` | nyckel (scope) eller session | versionen som tar.gz |
| `POST /d/<namn>/versions` | **bara nyckel** (scope) | publicera: kroppen är tar eller tar.gz. `?dry_run=1` validerar bara, `?overlay=1` lägger filerna ovanpå aktuell version. Valfri anteckning i huvudet `X-Dash-Note` (UTF-8, högst 200 tecken). |
| `POST /d/<namn>/current` | **bara nyckel** (scope) | `{"version": "…"}`: rollback eller framåt |
| `POST /mcp` | **bara nyckel** | Claude-connectorn (MCP), se nedan |
| `POST /oauth/register`, `GET/POST /oauth/authorize`, `POST /oauth/token` | se nedan | OAuth för connectorn |

Svar på publicering:

```json
{"ok": true, "url": "/dashboard/sales@2026-12-19-085512/", "current": "/dashboard/sales/",
 "result": {"version": "2026-12-19-085512", "unchanged": false, "dry_run": false, "files": 11, "bytes": 342383, "pruned": []}}
```

Fel har formen `{"error": "<kod>", "message": "<text>"}` med 400 (`invalid`), 401 (`key_required`, `bad_key`),
403 (`out_of_scope`, `browser`), 404 (`not_found`), 413 (för stor), 429 (`rate_limited`), 503 (`busy`) och 507 (`quota`).
Serverfel (500) skickar ingen detalj ut. Detaljen finns i loggen.

**Klient:** `bin/dashpost-push` behöver bara bash, curl och tar (`--help` visar allt). Exempel:

```
export DASHPOST_URL=https://example.com/dashboard/_api/v1
export DASHPOST_KEY=…            # eller en fil i ~/.config/dashpost/push.key (600)
dashpost-push --whoami
dashpost-push --check sales ./site                     # validera utan att publicera
dashpost-push --note "Vecka 51" sales ./site           # publicera
dashpost-push --versions sales
dashpost-push --get sales current ./hamtad             # hämta aktuell version för att bygga vidare
dashpost-push --rollback sales 2026-12-12-140545
```

## Säkerhet

### Nycklar

- **En nyckel per publicerare och syfte**, till exempel `sales-routine`. Den gäller bara vissa dashboards (`scopes`:
  namn, `prefix-*` eller `*`) och har ett **läge**:
  - `data` (standard): nyckeln får bara skicka `data/*.json|csv|tsv|txt` och `dashboard.json`, och av den används
    bara `updated`. Allt annat tas från aktuell version. En läckt datanyckel kan alltså visa fel siffror, men kan
    inte köra kod i webbläsaren.
  - `full`: hela dashboarden, inklusive HTML och JS. Den ska bara användas lokalt eller i miljöer du litar på.
- **Format:** `dpk_<id>_<hemlighet>`. id:t är 10 hextecken och inte hemligt. Hemligheten är 32 slumpbyte
  (256 bitar) i base64url.
- **Lagring:** `~/.config/dashpost/keys` (600) har en JSON-rad per nyckel med `SHA-256("dash-publish-key-v1\0"
  id "\0" hemlighet)`, aldrig själva hemligheten. Med 256 bitars entropi räcker en snabb hash. Jämförelsen görs i
  konstant tid, och okända id räknar en hash ändå.
- **Utfärdas lokalt** på servern av användaren som äger lagret. Nyckeln skrivs en enda gång, till stdout eller
  till en ny fil (600) med `--out`:
  ```
  dashpost key new --name sales-routine --scope sales --mode data --days 90
  ```
  Giltighetstiden är 1–365 dagar (standard 90).
- **Återkalla:** `dashpost key revoke <id>`. Nyckelfilen läses vid varje anrop, så det gäller direkt. Utgångna
  och återkallade nycklar ligger kvar i filen som spår, och `key list` visar läget.
- Nycklar skrivs **aldrig** i loggar, commits, notiser eller dokumentation. Granskningsloggen och journalen har bara
  id och namn. `dashpost-push` skickar nyckeln i ett huvud via en fildeskriptor (`-H @<(…)`), så den syns inte i `ps`.

### Transport och åtkomst

- Bara HTTPS via nginx. Tjänsten binder bara loopback, och klienten vägrar `http://` utom mot 127.0.0.1/localhost.
  Porten behöver aldrig öppnas i brandväggen.
- **GET** kräver nyckel (inom scope) eller en giltig inloggningssession med ett konto i allowlistan. Bara `/health` är öppen.
- **Skrivning** kräver `Authorization: Bearer`. Kakan `dash_session` godtas aldrig för skrivning, och en begäran med
  `Origin`-huvud (alla webbläsar-POST) nekas med 403. CSRF från en sida i webbläsaren är därför inte möjligt. CORS
  är inte påslaget.
- **Rate limit:** nginx tillåter 30 anrop/min per IP med burst 20. I tjänsten spärras en IP i 15 minuter efter 10
  felaktiga nycklar, en nyckel får publicera högst 30 gånger per timme, och högst 2 tunga jobb (publicering, arkiv)
  körs samtidigt.
- **Storlek:** 20 MB i nginx (`client_max_body_size`) och i tjänsten. Uppackningen räknar byte och poster, så en
  gzip-bomb stoppas (även i pax-huvuden). Kvoter och lägsta lediga diskutrymme kontrolleras före varje ny version.
- **Uppackningen** skriver bara via validerade relativa sökvägar till en ny tom katalog (`create_new`, 0644/0755). Den
  följer aldrig symlänkar och skapar inga andra filtyper. Testerna (`cargo test`) täcker traversal (`../`,
  absoluta, `a/../../`), symlänkar, hårda länkar, FIFO, dolda filer, fel filändelser, dubbletter, trasig JSON,
  storleksgränser, gzip-bomb, scope, nyckelkontroll, datanyckelns begränsningar, gallring och rollback.

### Granskningslogg

`~/.local/state/dashpost/audit.log` (600) och journalen (`journalctl -u dashpost`) har en JSON-rad
per publicering, rollback, nyckelhändelse och nekad nyckel. Raden har tid, IP, åtgärd, dashboard, version, nyckelns
id och namn, läge, uppladdad storlek, filer, byte, status och felkod. Nyckeln själv loggas aldrig, och vid fel nyckel
loggas bara id-delen.

### Uppladdad HTML på sajtens origin (viktigaste risken)

Allt under `/dashboard/` körs på sajtens origin, samma origin som inloggningen. En dashboard med elak JS (från
en läckt **full** nyckel eller en lurad agent) skulle i en inloggad användares webbläsare kunna:

- läsa alla andra dashboards och deras data (samma origin, kakan skickas med), och läsa API:ts GET via sessionen.
  Det ger inget utöver vad sidorna redan visar.
- öppna `/dashboard/_auth/login` med `window.open` och, eftersom det är samma origin, läsa och ändra den sidans DOM.
  Då kan den **fånga rootcard-lösenordet** när det skrivs in. Sidans CSP skyddar inte mot en öppnare på samma
  origin.
- **inte** läsa kakan (HttpOnly) och **inte** skriva via API:t (kräver nyckel i ett huvud, och POST med `Origin`
  nekas).
- skicka ut data till andra värdar. Det begränsas av CSP:n nedan (`connect-src`/`img-src 'self'`, `form-action
  'self'`). Navigering till en annan sida kan ingen CSP stoppa.

Åtgärder:
1. **Datanycklar** som standard. Externa miljöer får aldrig en full nyckel.
2. **Huvuden för `/dashboard/`** (i `deploy/nginx-dashpost.conf`): `Content-Security-Policy: default-src 'self';
   script-src 'self' 'unsafe-inline' https://track.webpulseanalytics.com; style-src 'self' 'unsafe-inline'; img-src
   'self' data: blob:; font-src 'self' data:; connect-src 'self' https://track.webpulseanalytics.com; frame-src 'self'; frame-ancestors 'self'; form-action 'self'; base-uri 'none';
   object-src 'none'`, plus `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` och
   `X-Frame-Options: SAMEORIGIN`. Dolda filer ger 404. `'unsafe-inline'` behövs eftersom de flesta dashboards har
   inline-skript. Externa resurser blockeras, utom webpulse-analysen som listsidan (`site/index.html`) laddar.
3. **Långsiktigt (öppen fråga):** lägg dashboardinnehållet på en egen origin (t.ex. `dash.example.com`) med en egen
   kaka, så att uppladdad JS aldrig delar origin med inloggningssidan. Då kan CSP:n också skärpas med nonce.

### Molnsessioner och nyckeln

- Nyckeln läggs som **miljövariabel** `DASHPOST_KEY` i den molnmiljö som agenten eller rutinen använder. Miljön
  måste tillåta nät till sajten. Klienten hämtas med nyckeln:
  ```
  curl -fsS -H @<(printf 'Authorization: Bearer %s\n' "$DASHPOST_KEY") \
    "$DASHPOST_URL/client/dashpost-push" -o /tmp/dashpost-push && chmod +x /tmp/dashpost-push
  ```
- **Risker:**
  - Alla sessioner i miljön ser variabeln, även de som läser opålitligt webbinnehåll. Prompt injection kan få agenten
    att skriva ut nyckeln eller skicka den någonstans.
  - Miljöns inställningar syns för den som har åtkomst till kontot.
- **Begränsningar:**
  - En datanyckel per dashboard och rutin.
  - Kort livslängd: 30–90 dagar, sedan förnyas den.
  - En egen miljö för rutinen, med så snäv nättillåtelse som möjligt.
  - Läs granskningsloggen då och då.
  - Återkalla direkt vid misstanke.
- Installationsskriptet i en molnmiljö ser **inte** miljöns variabler. Därför är `/client/dashpost-skill` och
  `/client/dashpost-push` öppna, och skillet installeras med en fast adress utan nyckel.
- Värsta fallet med en läckt datanyckel: fel siffror i en dashboard tills någon gör rollback. Ingen kod körs.

## Säkerhetsgranskning 2026-12-12 (före första release)

Genomgång av API:t, klienterna, `dashpost setup` och de publicerade dashboards som fanns. Beroendena (153 crates i
Cargo.lock) kontrollerades mot OSV, och inga kända sårbarheter hittades.

| # | Fynd | Allvar | Läge |
|---|---|---|---|
| 1 | Uppladdad HTML/JS delar origin med inloggningssidan. Kod från en **full** nyckel kan visa en falsk inloggning (även med rätt URL via `history.pushState`) och fånga rootcard-lösenordet. Ingen CSP eller kontroll i sidan kan stoppa det på samma origin. | Hög (kräver full nyckel) | Dokumenterat. Åtgärd: datanycklar som standard. Långsiktigt: innehåll på egen origin. |
| 2 | "En datanyckel kan inte köra kod" gäller bara om dashboarden visar data säkert. CSP:n tillåter `'unsafe-inline'`, så data som läggs i `innerHTML` utan escaping kan köra skript (`<img onerror>`). | Hög (om dashboarden gör fel) | Åtgärdat i ramverket: `dash.esc()` i dash.js, regeln i README, SKILL.md och här. Exemplen använder `textContent`. |
| 3 | Rate limit per IP bygger på `X-Real-IP` från nginx. Saknas huvudet räknas alla som samma IP, och en angripare kan då spärra alla i 15 minuter. | Låg | Mallen för nginx sätter huvudet. Tjänsten binder bara loopback, så huvudet kan inte förfalskas utifrån. |
| 4 | `/client/<namn>` läser från `DASHPOST_CLIENTS_DIR`. Namnen valideras, symlänkar och filer över 1 MB nekas, och nyckel eller session krävs. Katalogen ska bara vara skrivbar för ägaren. | Info | Ok |
| 5 | Klienten som hämtas från servern körs med `bash`. Den som kontrollerar servern kontrollerar därför klienten. HTTPS krävs (http bara mot loopback). | Info | Ok, by design |
| 6 | `dashpost setup` validerar origin, användare och sökvägar (ingen injektion i unit- och nginx-filer), skriver bara till en tom katalog och rör inte systemet. | Info | Ok, med tester |

Regel för dashboards: värden från `data/` visas med `textContent` eller `dash.esc()`, aldrig rått i `innerHTML`.
Bibliotek läggs lokalt (CSP:n blockerar externa källor). SVG och JS kan bara laddas upp med full nyckel.

## Inloggning med GitHub och Google (2026-12-12)

- OAuth 2.0 authorization code med PKCE (S256). `state` är 32 slumpbyte, gäller 10 minuter, kan bara användas en
  gång och måste stämma med kakan `dash_oauth` (HttpOnly, SameSite=Lax, bara `/dashboard/_auth/oauth`). Det stoppar
  inloggnings-CSRF, alltså att någon loggar in offret på angriparens konto.
- Callback-adressen är fast (`<första origin>/dashboard/_auth/oauth/<leverantör>/callback`), och `next` går genom
  samma `safe_next` som rootcard.
- Kodbytet och användaranropet går bara till leverantörens fasta https-adresser (ingen redirect följs, svaret är
  högst 256 kB). Access-token används bara för att hämta användaren och sparas inte. GitHub begärs utan scope.
  Google begärs med `openid email`, och e-posten används bara i loggen och bara om den är verifierad.
- Konton är `github:<numeriskt id>` och `google:<sub>`, inte användarnamn eller e-post, som kan bytas eller
  återanvändas. Allowlistan avgör, precis som för rootcard. Leverantören gör bara identifieringen.
- Klienthemligheten läses från en fil, inte från miljön, så att den inte syns i `systemctl show` eller `/proc`.
- Påbörjade inloggningar hålls i minnet (högst 256). nginx-mallen har därför en rate limit på `/dashboard/_auth/`
  (`dashpost_auth`, 60/min per IP), så att en enskild klient inte kan fylla listan.

## Egna nycklar på webben (2026-12-12)

- Inloggade (konton i allowlistan) skapar, listar och återkallar egna nycklar på `/dashboard/_shared/keys.html`
  via `GET/POST /dashboard/_api/v1/keys` och `POST …/keys/<id>/revoke`. Nyckeln får fältet `owner`, och man ser
  och återkallar bara sina egna.
- CSRF: skrivning kräver en giltig session, `Origin` lika med en av `DASHPOST_ORIGINS` och
  `Content-Type: application/json`. Ett formulär från en annan sajt kan inte uppfylla det, och en annan origin får
  inte skicka JSON utan preflight, som tjänsten inte svarar på. Nyckel-API:t (Bearer) nekar fortfarande alla
  anrop med `Origin`.
- Standard är `*` och `full`, eftersom målet är att Claude ska kunna skapa dashboards. Sidan erbjuder `data` och
  begränsade scopes. Högst 20 aktiva nycklar per konto och högst 365 dagar.
- Risken från fynd 1 (full nyckel ⇒ JS på sajtens origin) gäller alla som får skapa full-nycklar. Den som står i
  allowlistan räknas därför som betrodd att publicera kod. Stäng av med `DASHPOST_SELF_SERVICE=0` om det inte
  stämmer.

## Claude-connectorn: MCP och OAuth (2026-12-12)

Vanliga Claude (claude.ai, Desktop, mobil, Cowork) har varken skal med miljövariabler eller filsystem för skills,
och nyckeln får inte klistras in i en prompt. Därför är dashpost en egen MCP-server med OAuth, som Claude lägger
till som "custom connector". Samma connector fungerar i Claude Code (`claude mcp add --transport http …`).

- **MCP** (`POST /dashboard/_api/v1/mcp`, `src/mcp.rs`): Streamable HTTP utan sessioner och utan SSE. Varje POST är
  ett JSON-RPC-meddelande (eller en batch) och får ett JSON-svar; notiser ger 202. GET/DELETE ger 405. Metoder:
  `initialize`, `ping`, `tools/list`, `tools/call`. Verktygen (`whoami`, `list_dashboards`, `get_dashboard`,
  `list_versions`, `dashboard_template`, `publish_dashboard`, `rollback_dashboard`) går genom samma lager och
  kontroller som API:t: scope och läge, `Store::publish_files` (samma `Writer` som tar-uppackningen), rate limit per
  nyckel, `heavy`-semaforen och granskningsloggen (`"via": "mcp"`). Fel i verktygen blir `isError`, inte
  protokollfel.
- **Behörighet:** bara `Authorization: Bearer <nyckel>`; sessionskakan godtas aldrig här. Utan eller med fel nyckel
  svarar tjänsten 401 med `WWW-Authenticate: Bearer resource_metadata="…"` (RFC 9728), så att klienten hittar
  inloggningen. `Origin` nekas inte (till skillnad från resten av API:t): utan kakor finns ingen CSRF, och
  webbläsarbaserade MCP-klienter ska fungera. CORS `*` på `/mcp`, `/oauth/register`, `/oauth/token` och metadata.
- **OAuth 2.1:** utfärdaren är sajtens origin, så metadata ligger i roten: `/.well-known/oauth-authorization-server`
  (RFC 8414) och `/.well-known/oauth-protected-resource[/dashboard/_api/v1/mcp]`. nginx-mallen skickar dem till
  `dashpost serve`. Bara `authorization_code` med PKCE S256.
  - **Registrering** (RFC 7591) sparar inget: klient-id:t är `dpc_<base64url(JSON med namn, redirect_uris,
    om klienten har hemlighet)>.<HMAC>` med en nyckel härledd ur dashpost-auths hemlighet. En eventuell
    klienthemlighet är en HMAC av id:t. redirect_uri måste vara https, eller http mot localhost/127.0.0.1/[::1]
    (Claude Code), utan fragment och utan `user@`. Högst 30 registreringar per IP och timme.
  - **Godkännande:** `/oauth/authorize` kontrollerar klient, redirect_uri (exakt), `response_type=code` och PKCE
    innan något visas; fel klient eller redirect_uri ger en felsida, aldrig en redirect. Begäran sparas i minnet
    (15 min, högst 2000) under ett slumpat id, och inloggningen får `next=/dashboard/_api/v1/oauth/authorize?req=<id>`
    (så går `next` igenom `safe_next` och tappar inga parametrar). Sidan visar klientens namn och värden den
    skickar tillbaka till, kontot, och val av läge, scope och livslängd. Svaret kräver session och att `Origin`
    är sajtens (CSRF). Sidan har `frame-ancestors 'none'` och `X-Frame-Options: DENY` (clickjacking), men ingen
    `form-action`, eftersom webbläsare tillämpar den även på redirecten tillbaka till klienten.
  - **Koden** (32 slumpbyte) gäller 5 minuter och bara en gång, även om bytet misslyckas. Bytet kräver samma
    klient-id, rätt hemlighet för klienter med hemlighet, samma redirect_uri om den skickas, och PKCE.
    Misslyckade byten räknas i samma spärr per IP som fel nycklar.
  - **Åtkomsttoken är en vanlig nyckel** (`owner` = kontot, namn efter klienten, t.ex. `claude`), med det läge,
    scope och den livslängd man valde. Den syns och återkallas på API keys-sidan och räknas mot taket på 20 aktiva
    nycklar. Ingen refresh-token: när nyckeln går ut eller återkallas ber Claude om en ny inloggning.
- **Avstängt** om dashpost-auths hemlighet, `DASHPOST_ORIGINS` eller självbetjäningen saknas
  (`DASHPOST_SELF_SERVICE=0`): då svarar metadata och OAuth 404, och `/mcp` godtar bara nycklar man skapat själv.
- **Risker:** samma som för egna nycklar på webben (en full nyckel kan publicera JS på sajtens origin). Nytt är att
  en annan sajt kan starta ett godkännande mot en egen redirect_uri; den inloggade måste då själv klicka **Allow**
  på en sida som visar klientens namn och värd. Det är OAuths vanliga risk och skälet till att värden visas.
  Claude-apparna anropar från Anthropics servrar, så nyckeln passerar dem; den sparas där som connectorns token.
