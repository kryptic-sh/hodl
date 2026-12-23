# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- A send is shown for confirmation before it is signed: the recipient in full,
  the amount, the fee and its rate, the total, what is left and the change.
  Nothing is sent until you press `y`; `Esc` goes back to the form. The `y`
  counts once no key has been pressed for a moment, so a key held down does not
  send. A `y` given more than a minute after the send was built builds it again
  and shows the new one. The form's button is now "Review & send".

### Changed

- A send built once the scan on Accounts has finished no longer walks every
  address again, which for a large wallet over Tor could outlast the idle lock.
  It asks about the addresses that held something and the ones hodl hands out,
  and looks past the last one used. Coins paid since to another address that was
  empty then are picked up after a rescan (`R`).

### Fixed

- hodl spends its own change on Bitcoin, Litecoin, Dogecoin and Bitcoin Cash. It
  collected coins from receive addresses only, so change showed in the balance
  and could not be sent. Change already in your wallet can now be spent.
- Dogecoin and Bitcoin Cash fees are worked out from the size of the transaction
  they are paid for. They came out well under the rate asked, so a send could
  stay unconfirmed or be refused by the network.
- Bitcoin and Litecoin sends no longer pay up to about a fifth more than the fee
  rate asked: every transaction was taken for larger than it is.
- A send that leaves less change than the network relays now pays it as fee
  rather than building a transaction that is refused, the whole balance can be
  sent without a change output, and an amount too small to relay is refused.
  "Insufficient funds" names the most that can be sent.
- The Custom fee tier applies on Litecoin, Dogecoin and Bitcoin Cash, where the
  typed rate was dropped without a word. It is no longer offered on Ethereum and
  BNB Smart Chain, where a sat/vB rate means nothing, and a rate typed while
  another tier is chosen is refused.
- The replace-by-fee box is offered on Bitcoin only. On the other chains a tick
  was of no use, and nothing said so.
- Sends on Ethereum and BNB Smart Chain no longer fail before signing, and a
  signature that the network would have rejected now and then is encoded as it
  should be. The most a send may pay per gas is twice the node's gas price plus
  the tip, so that a rise in the price does not leave it waiting. Sends are from
  the first account, and have not been tried on a live network yet.
- A contact whose address holds non-ASCII characters no longer crashes the Send
  screen's address book.
- A typed amount is read exactly. It went through floating point, so with 18
  decimals 1.1 came out a little more than 1.1, a whole balance could not be
  typed, and an amount below the smallest unit made a send of nothing. More
  decimals than the coin has are now refused, not rounded. The Send screen shows
  the balance in coins rather than in the smallest unit.
- `electrum3.cipig.net` is no longer a default server for Litecoin or Dogecoin:
  the name no longer resolves. A `config.toml` saved from Settings still lists
  it; remove it there.

### Security

- A send is reported as made only when the server answers with the id of the
  transaction hodl signed; hodl showed whatever it answered. Any other answer is
  reported as "may have been sent", with the transaction's id to look for.
- A "may have been sent" error leads back to Accounts only. Any key used to
  close it and return to the filled form, one press from sending again. A send
  that stopped before it was signed now says that it was not sent.
- Text from a server that is printed to the terminal as hodl quits has its
  control characters removed.
- The idle lock applies on every screen of an open wallet. It worked on Accounts
  only: Addresses, Receive, Send, Settings and the address book stayed open for
  as long as hodl ran. A running scan or build no longer puts it off, and time
  the computer sleeps counts. A send not yet confirmed is dropped; one you have
  confirmed goes on, and Accounts says how it ended after you unlock. A scan
  goes on too, with public keys and addresses alone, and is shown once you
  unlock the same wallet.
- Restore refuses an empty vault password, as Create does. Two empty fields made
  a vault that Enter alone opens. If one of yours does, restore your recovery
  words, with the BIP-39 passphrase if you set one, under a new name with a
  password (`hodl restore <new-name>`), check that it shows the same addresses,
  and then delete the old `wallets/<old-name>.vault` with every copy and backup
  of it. If you no longer have the words, send the funds away before you delete
  the vault. If somebody else may have had such a file, send the funds to a new
  wallet.
- On Linux and macOS, what hodl keeps in its data directory is yours alone:
  vaults, wallet metadata, `hodl.log`, scan caches and the lock file of
  `known_hosts.toml` are made with mode 0600, and the directories with 0700.
  They took their mode from the umask, which usually let other users of the
  computer read them, a vault included. What is there already is narrowed at
  start, as are `known_hosts.toml`, `config.toml` (which may hold an RPC key)
  and `address_book.toml` as 0.7.1 and earlier left them. Only files with hodl's
  names are touched, `wallets/` and `cache/` keep their mode when they hold
  anything else, as a directory you name with `--data-dir` always does, and a
  symlink is left as it is, with a warning in `hodl.log`. Copies and backups
  made before keep the old one: narrow or delete them. If another user may have
  read a vault and its password is weak, send the funds to a new wallet: a new
  password does not change a copy already made.
- A vault is on the disk before hodl reports it made, where a power cut could
  lose it, and one that another hodl made under the same name in the meantime is
  no longer overwritten. A temporary copy of a vault (`.tmp`) left in `wallets/`
  by a write that was cut short is removed at start when it is the same as the
  vault, byte for byte. Any other is kept and named on the lock screen and in
  `hodl.log`: it may be a vault you have nowhere else, so check that before you
  delete it.
- Create and Restore show a `*` for each character of the vault password, its
  confirmation, the BIP-39 passphrase and the recovery words being typed, which
  were shown as typed. `F2` shows the field you are in and hides it again;
  leaving the field and the idle time hide it too.
- Create asks for the BIP-39 passphrase twice: mistyped once, it made a wallet
  that your words and the passphrase you meant do not restore.
- The lock screen forgets a half-typed password after the idle time. It said it
  had locked and left the password in the field.
- Create and Restore hide the mnemonic after the idle time, until a key is
  pressed.
- A server or proxy that answers slowly or not at all can no longer hold hodl
  for as long as it likes, with a scan or a send waiting on it. A request to an
  Ethereum or Monero server is given up on after 60 seconds, redirects and all.
  With Electrum, connecting (the name lookup and SOCKS5 included), the TLS
  handshake and each reply have 60 seconds as a whole, where only silence was
  limited, and connecting not at all.
- A scan ends with an error naming the server when that server reports more than
  any wallet uses: a used Bitcoin-family address past the first 10,000 of its
  branch, or an Ethereum or BNB account with a balance past the first 1,000. It
  walked on for as long as the server said so. Balances too large to add up no
  longer crash hodl or wrap round to a small number: they stop at the largest
  one hodl holds, about 18.4 ETH or BNB, and are shown as "at least" that.
- Text from a server is cut short, and its control, direction and zero-width
  characters are shown escaped wherever hodl repeats it: in errors, on screen,
  on quitting and in the log. Only some errors were cut, so a server could fill
  a message or the log, and some kept characters that act on a terminal or
  change what is read.
- A server showing another certificate than the pinned one is named on the
  Accounts screen even when another server of the chain connects. Until now that
  left only a line in the log. If the change is expected, remove the server's
  line from `known_hosts.toml` and restart; if not, someone may be intercepting
  the connection.
- hodl wipes its own copies of a typed vault password, BIP-39 passphrase and
  recovery words once it has used them. Some were freed as they were.
- The recovery words of a new wallet were copied each time the screen showing
  them was drawn, and no copy was wiped. Drawing that screen no longer copies
  them, and hodl's own copy is wiped when you leave it.
- The key made from the vault password and the decrypted contents of the vault
  are wiped however opening or writing it ends. A wrong password left the key in
  memory, and the decrypted seed was never wiped.
- Unlocking a wallet and sending left copies of the wallet's seed in memory.
  Each copy hodl keeps now stays where it was written and is wiped when dropped:
  the open wallet's on lock, a send's once it is signed.
- Private keys that hodl derives, to sign a send or to work out an Ethereum, BNB
  or Monero address, are wiped after use, those of a send whose signing fails
  too. They were left in memory.
- The parsed recovery words, the working memory of the password's key derivation
  (Argon2id), the hasher that makes the scan-cache key and Monero's scalars are
  wiped once used, where they were freed as they were.
- The key of the scan cache is wiped however its use ends. Unlocking a wallet
  left a copy of it in memory.

## [0.8.0] - 2026-12-23

### Added

- Navio (NAV) support, in place of NavCoin: balance, history and receive on
  Navio's transparent side (sending does not work yet: see Known limitations).
  Wallets use BIP-84 native segwit (`m/84'/130'/0'`, `nv1…` addresses). The
  default server is `electrum.nav.io:50002`. Confidential (BLSCT) addresses are
  not supported yet: see Known limitations.
- `hodl --completions <SHELL>` prints a completion script (bash, zsh, fish,
  powershell or elvish), `hodl --man` the man page, and `hodl --man-dir <DIR>`
  writes `hodl.1` and a page for each subcommand into an existing directory.
  None of them touches the data directory. The AUR, Alpine and Homebrew packages
  install the man pages and the bash, zsh and fish completions.

### Changed

- **Breaking: NavCoin is replaced by Navio**, a different chain, and hodl no
  longer shows or spends NavCoin. Your vault and other settings load as before,
  and:
  - A `[chains.nav-coin]` block in the config is ignored, with a warning in
    `hodl.log`, and the next time you save Settings it is erased from the file.
    To use your own Navio server, add it under `[chains.navio]`.
  - NavCoin contacts in the address book are skipped, with a warning in
    `hodl.log`, and are erased from the file the next time you edit the address
    book. Copy them first if you want them.
  - Do not reuse an old NavCoin address as a Navio recipient: `N…` addresses of
    the two chains look alike, so it passes the address check.
  - Navio has its own scan cache, `navio.cache`; an old `nav.cache` is ignored.
  - For NavCoin, use another NavCoin wallet, or keep 0.7.1 **with its own copies
    of your files**. Before you run 0.8.0, copy hodl's config and data
    directories (by default `~/.config/hodl` and `~/.local/share/hodl`, on
    Linux, macOS and Windows alike) to `config/hodl` and `data/hodl` in a new
    folder, and run 0.7.1 with `XDG_CONFIG_HOME` and `XDG_DATA_HOME` set to the
    absolute paths of that `config` and `data`. Do not let the two versions
    share these files: after 0.8.0 saves Settings, 0.7.1 cannot read the config
    and silently runs on defaults, with Tor off and your own servers ignored;
    and once the address book holds a Navio contact, 0.7.1 opens it empty, and
    its next edit deletes every contact.
- The bundled root certificates that check Ethereum and Monero RPC servers no
  longer include Atos TrustedRoot 2011, the Buypass Class 2 and 3 roots,
  Certigna Root CA, DigiCert Trusted Root G4, the QuoVadis Root CA 1 G3 and 3
  G3, SecureSign Root CA12, emSign Root CA - C1, or emSign ECC Root CA - C3 and
  G3. A server whose certificate chains only to one of them no longer connects.
  Electrum servers, which hodl pins on first use, are not affected.
- Text fields in forms and pickers pick up the Vim-compatibility fixes of the
  `hjkl` editor crates 0.46.
- The AUR, Alpine and Homebrew packages describe hodl as "Light crypto wallet
  for the terminal" (the AUR adds "(binary release)") and link to
  <https://www.kryptic.sh/projects/hodl/> instead of `hodl.kryptic.sh`. The AUR
  package's maintainer is now `mxaddict <mxaddict@kryptic.sh>`, and the
  `LICENSE` in its AUR repository is 0BSD, covering the package sources only;
  hodl itself stays MIT.
- A prerelease tag (`v1.2.3-rc1`) publishes nothing to the AUR or Homebrew and
  builds no Alpine `.apk`.
- GitHub release notes are this changelog's section for the version.

### Removed

- **Breaking: the OS keyring option.** `hodl init --keyring`,
  `hodl restore --keyring`, `hodl keyring remove` and the onboarding checkbox
  "store password in OS keyring" never stored anything: released builds left the
  feature out and reported success. There is nothing to delete from your
  keyring, and a wallet set up this way opens with its password as before.
  Remove the flags and the subcommand from scripts; they are now rejected. A
  build with `--features keyring` still has the option, untested on every OS.
- **Breaking: Intel macOS (`x86_64-apple-darwin`) builds.** From this release
  there is no `hodl-<tag>-x86_64-apple-darwin.tar.gz`, and the Homebrew formula
  installs on Apple Silicon only. Intel Mac users can keep using the archive on
  the [0.7.1 release](https://github.com/kryptic-sh/hodl/releases/tag/v0.7.1);
  building later versions from source on Intel is not tested.

### Fixed

- **A segwit address of another chain is no longer accepted as a recipient.**
  Bitcoin and Litecoin ignored the bech32 prefix, so sending BTC to an `ltc1q…`
  address was signed and paid the same key hash on Bitcoin. A base58 address of
  another chain passed the send form and failed only at signing. Both are now
  rejected in the form and checked again at signing.
- Bitcoin and Litecoin segwit wallets can pay legacy and P2SH recipients. The
  send form accepted them, then signing failed with a bech32 parse error.
- An address book that fails to parse is no longer opened as an empty one, which
  the next edit would have saved over it, and the send screen says why it has no
  contacts. A mistyped table or key in it is an error too.
- `[tor]` with only `enabled = true` is accepted, with the proxy at
  `socks5://127.0.0.1:9050`.
- `[chains.bitcoin-sv]` and `[chains.e-cash]` blocks, and contacts on those
  chains, are skipped with a warning in `hodl.log`, as NavCoin ones are.
- A wallet list that cannot be read is reported on the lock screen, not shown as
  empty.
- Leaving the Send screen with Ctrl+C or Ctrl+D during a broadcast no longer
  drops its outcome: the accounts screen shows it, and quitting hodl before it
  ends says so.
- A broadcast that fails says that the transaction may have been sent: a server
  can accept it and lose its reply, and the next one then refuses it. Check
  before sending again.
- The accounts screen shows its messages, such as why the address book did not
  open. Until now they were never drawn.
- New settings, address book and pinned-certificate files can be read by you
  only (Linux and macOS).
- The address book is not saved over an edit made to its file while it was open.
- The certificate mismatch prompt now opens. A server showing another
  certificate than the pinned one, a renewed one included, was reported as a
  network error, and the way on was to edit `known_hosts.toml`. When no other
  server of the chain connects, hodl now shows both fingerprints and asks.
- Saving the address book, settings or pinned certificates can no longer leave a
  half-written file, and keeps a symlink a symlink and an existing file's
  permissions.
- Pinning a certificate reads `known_hosts.toml` again first, so pins added or
  removed since hodl started are not written over.
- The Homebrew formula loads on Homebrew 7. `brew tap kryptic-sh/tap` failed
  with "invalid syntax in tap", so no kryptic-sh tool could be installed; the
  0.7.1 formula in the tap has already been patched the same way.

### Security

- **Electrum TLS connections check that the server holds the key of its
  certificate.** Any handshake signature was accepted, so someone who could
  intercept your connection passed the pin, or a first connection, with the
  server's certificate, which is public. They could show false balances and
  history, see which addresses you asked about, and hold back or read what you
  sent. TLS through Tor was open to the exit node in the same way.
- **Breaking: an Electrum certificate hodl cannot check is refused:** an X.509
  v1 certificate, or one whose key is not RSA of 2048 to 8192 bits, P-256, P-384
  or Ed25519. If your own server has such a certificate, reissue it as v3 with
  one of those keys, and trust the new one when hodl asks. The default testnet
  servers `testnet.qtornado.com` and `v22019051929289916.bestsrv.de` have v1
  certificates and are no longer defaults; a `config.toml` saved from Settings
  still lists them, so remove them there.
- **A send above a fee ceiling is refused.** hodl used whatever fee rate the
  server quoted, so a hostile or broken server could turn all your change into
  fee. A rate or a total fee above these is now refused, a typed custom rate
  included, with a message naming the fee and the limit. hodl still does not
  show the fee before you send.

  | Chain               | Rate            | Total fee |
  | ------------------- | --------------- | --------- |
  | Bitcoin and testnet | 5,000 sat/vB    | 0.25 BTC  |
  | Litecoin            | 5,000 sat/vB    | 1 LTC     |
  | Dogecoin            | 500,000 sat/vB  | 100 DOGE  |
  | Bitcoin Cash        | 1,000 sat/vB    | 0.1 BCH   |
  | Navio               | 10,000 sat/vB   | 10 NAV    |
  | Ethereum            | 10,000 gwei/gas | 0.5 ETH   |
  | BNB Smart Chain     | 1,000 gwei/gas  | 0.1 BNB   |

- **Sends on Bitcoin, Litecoin, Dogecoin and Bitcoin Cash check what each coin
  is worth.** hodl took the server's word for it, and an understated coin has
  the difference paid as fee, past any ceiling. On Dogecoin, whose signatures do
  not cover the value, one lie was enough. On the other chains a signature
  covers its own coin's value only, so a server could lie about a different coin
  in each of two attempts, as when you send again after a failure, and join the
  signatures into one valid transaction. hodl now fetches the transaction each
  coin comes from, checks it against the coin's txid, and refuses the send,
  naming the server, if the value or the address differs or the transaction
  cannot be had. An unconfirmed Litecoin coin from a transaction with a MWEB
  part cannot be checked: the send is refused until it is confirmed. Until you
  upgrade, send only through a server you trust, and do not retry a failed send
  through one you do not.
- **A server that stops answering is given up on.** hodl waited without end for
  one that fell silent in a TLS handshake or over a reply; it now drops it after
  30 seconds, and refuses a reply longer than 16 MiB.
- **Breaking: an Electrum URL with an unknown scheme, or a `tls` value that
  disagrees with it, stops hodl at start.** Anything but `ssl://` and `tls://`,
  `SSL://` and typos included, connected in plain text, and `tls` was never
  read, so your addresses and transactions could cross the network unencrypted.
  Write `ssl://` or `tls://` with `tls = true`, or `tcp://` with `tls = false`.
- **Breaking: a settings file that does not load stops hodl at start.** Until
  now one mistake in `config.toml` silently put every setting back to its
  default: Tor off, the public servers in place of yours, and the next Save in
  Settings overwrote your file. A `known_hosts.toml` that did not load silently
  forgot every pinned certificate. hodl now names the file, line, column and
  reason, contacts no server and leaves the file as it is. Unknown keys and
  tables are errors too, so a mistyped `[torr]` no longer leaves Tor off. That
  includes `tls` on a `json-rpc` or `lws` endpoint, which 0.7.1 ignored: remove
  it, and give the scheme in the URL. The documentation from 0.5.0 to 0.7.1 told
  users to write `bsc_mainnet`: write `bsc-mainnet`. If hodl stops, fix the line
  it names. Settings also refuses to save over a `config.toml` that no longer
  loads or was changed since hodl read it: restart hodl.
- **A scan, or a send not yet broadcasting, now stops when you leave its screen,
  open Settings or lock.** Until now it went on with the settings it had started
  with, so a scan begun with Tor off kept connecting directly after you switched
  Tor on. A request already on its way still completes. A broadcast goes on when
  you leave the Send screen or lock; saving a changed Tor setting stops it, and
  quitting hodl ends it: it may have been sent, so check before you send again.
- **`[tor] socks5` takes `socks5://host:port` or `socks5h://host:port` only**,
  and anything else now stops hodl at start; an empty value is accepted while
  Tor is off. With `socks4://` and some other forms, Ethereum server names were
  looked up outside the proxy. `socks5h://` now also works for Electrum servers.
- `hodl.log` and error messages name a server by its host only. Until now a
  failed connection logged the whole URL, API key included: if you have shared a
  log, change the keys in it. The log also no longer records your Ethereum, BNB
  Smart Chain and Monero addresses or the labels of skipped contacts, and a long
  server error is cut, so that a transaction a server echoes back stays out. An
  Electrum URL with a user name or password is refused.
- A server whose certificate differs from one pinned by another running hodl is
  no longer used.
- BIP-32 key derivation and Bitcoin-family and Ethereum signing move to `k256`
  0.14 with `crypto-bigint` 0.7.12, fixing RUSTSEC-2026-0387: arithmetic meant
  to run in constant time could branch on secret values.
- Ethereum and Monero RPC connections no longer trust certificate paths through
  the distrusted emSign intermediates (`rustls-webpki` 0.103.17 for
  RUSTSEC-2026-0382, `webpki-roots` 1.0.12 for RUSTSEC-2026-0381).
- `rustls` 0.23.47 fixes RUSTSEC-2026-0285, under which a server could send TLS
  1.3 handshake messages unencrypted and not be rejected. It affects Electrum
  and RPC connections. RPC handshakes stayed authenticated; Electrum ones did
  not check the server's key at all, as the first entry of this section says.

### Known limitations

- **Sending NAV does not work.** navio-core names a coin being spent by the hash
  of its output, where hodl writes a transaction id and an index, as Bitcoin
  does. hodl refuses a NAV send before asking the server for anything. What you
  receive at a hodl address shows in the balance and cannot be spent from hodl.
- Navio support covers the **transparent** side only. Sending to a confidential
  (BLSCT, `nav1…`) recipient is rejected with an explanation.
- **hodl does not show a BLSCT receive address yet.** It cannot scan or spend
  BLSCT outputs, and its vault keeps only the BIP-39 seed, from which it would
  derive a different address than navio-core and navio-electrum do for a
  mnemonic without a passphrase. Funds sent there would be recoverable by no
  shipping wallet.
- Navio's transparent addresses derive at `m/84'/130'/0'`. navio-electrum uses
  coin type 0, so recovering hodl-derived NAV there needs a custom derivation
  path. See `crates/hodl-chain-navio/README.md`.
- **Some P2SH recipients are refused.** A Dogecoin P2SH address (`9…` or `A…`)
  and a Bitcoin Cash one (`bitcoincash:p…`) pass the send form and are refused
  at signing; no funds move. Ask the recipient for a `D…` or `bitcoincash:q…`
  address.
- **Dogecoin and Bitcoin Cash fees come out too low.** hodl sizes these
  transactions as segwit ones, so a send with change pays about 76% of the
  estimated rate when it spends one coin and 50% when it spends ten. A Dogecoin
  transaction can stay unconfirmed until it expires. Bitcoin Cash nodes can
  refuse one that pays under 1 sat/byte, which at an estimate of 2 sat/vB
  happens from about 11 coins. The Custom fee tier does not help: the form
  offers it, but only Bitcoin and Bitcoin testnet use the typed rate; on other
  chains it is silently ignored and the send pays the Normal estimate. To set
  the fee yourself, send from another wallet restored from the same mnemonic, as
  the next entry describes.
- **hodl cannot spend its own change** on Bitcoin, Litecoin, Dogecoin and
  Bitcoin Cash. A send returns change to the change branch (`…/1/0`), and hodl
  spends only from receive addresses; the change still counts in the balance. To
  spend it, restore the mnemonic in another wallet, with its BIP-39 passphrase
  if one was set, on hodl's path, or that wallet looks empty: `m/84'/0'/0'` for
  Bitcoin, `m/84'/2'/0'` Litecoin, `m/44'/3'/0'` Dogecoin and `m/44'/145'/0'`
  Bitcoin Cash.
- **The idle lock works only on the Accounts screen.** On the Addresses,
  Receive, Send and Settings screens an unlocked wallet stays unlocked, and on
  the Accounts screen it does not lock while a scan runs, so a scan stuck
  connecting to a server keeps it open. Lock or quit before you leave hodl
  unattended.
- **Sending on Ethereum and BNB Smart Chain does not work.** hodl asks the
  server about an empty sender address, which it refuses, so a send fails before
  anything is signed and no funds move. To send, restore the mnemonic in another
  wallet, with its BIP-39 passphrase if one was set; hodl's account `N` is at
  `m/44'/60'/N'/0/0`.
- **Ethereum and BSC balances are capped at about 18.4 coins.** hodl holds them
  as a 64-bit count of wei. A larger account, or a larger total over accounts,
  shows as about 18.4, and the send form refuses a larger amount. The funds are
  unaffected; use another wallet to see or send more.
- **Monero shows a receive address only.** hodl reads no Monero balance or
  history and sends none, and the accounts screen shows an error for the chain.
  The address is on the Receive screen (`r`), and only with an `lws` endpoint
  listed under `[chains.monero]`, though hodl asks it nothing for the address.

## [0.7.1] - 2026-05-06

### Added

- `hodl keyring remove [name]` now prompts `[y/N]` before deleting the OS
  keyring entry; pass `-y` / `--yes` to skip. EOF on stdin (piped) is treated as
  abort. Closes #21.
- Lock screen renders an "auto-lock in NmNNs" hint below the keybind line. Color
  shifts to yellow in the final 30 s. Closes #22.
- Lock screen `1`–`9` keys (Normal mode) jump straight to the Nth wallet in the
  alphabetical list — same wallets the `w` picker shows, no overlay.
  Out-of-range slots surface a "no wallet at slot N" hint. Closes #29.

## [0.7.0] - 2026-05-06

### Added

- Splash screen animation at TUI launch via `hjkl-splash`. The cursor traces the
  H, O, D, L letterforms over the figlet "ANSI Regular" art block, then
  transitions to the lock / onboarding screen. Total animation runs ≤1.5 s; any
  keypress aborts immediately. Disable with `[ui] splash = false` in
  `~/.config/hodl/config.toml` (default `true`; existing configs without a
  `[ui]` block get the splash automatically). Art block moves from
  `apps/hodl/src/art.txt` to `crates/hodl-tui/src/splash/art.txt` as the single
  source of truth shared between the splash module and the `--help` banner.
  Closes #20.
- Keyring opt-in checkbox in the create + restore onboarding forms. Closes the
  deferred TUI-toggle item from #17 — first-run users no longer need to remember
  the `--keyring` CLI flag. The checkbox is the source of truth at submit time;
  passing `--keyring` pre-ticks it.

### Changed

- `hjkl-splash` 0.1 → 0.2. The new release made `Splash` own its time source:
  `Splash::new` anchors a wall-clock origin, `cells()` reads the current tick
  internally, and `advance()` is gone. The splash run loop now redraws at a
  fixed cadence and caps the total animation by elapsed wall-clock time instead
  of by manual tick count.

### CI

- `deny.toml` `[graph] targets` pinned to the actual ship platforms (Linux
  glibc/musl + macOS x86_64/aarch64). `keyring`'s `windows-native` feature pulls
  the entire Windows transitive subtree into `Cargo.lock`; without a `targets`
  filter, cargo-deny saw 4 versions of `windows-sys`, 2 of `windows-targets`,
  and the full leaf-crate matrix as ban violations. Those crates are gated on
  `cfg(windows)` and never built on the platforms we ship to, so dropping them
  from the analysed graph is the correct fix.

## [0.6.0] - 2026-05-05

### Added

- Opt-in OS keyring backend for vault password storage. New `keyring` Cargo
  feature on `hodl-wallet` wraps Secret Service / macOS Keychain / Windows
  Credential Manager via `keyring` v3 with the per-platform feature flags
  matched verbatim to the inbx 0.3.2 set (avoids the mock-backend silent-failure
  trap). Threat model: stores the typed vault password as a bearer credential
  keyed by wallet name; Argon2id + ChaCha20-Poly1305 seed-at-rest crypto is
  unchanged. Wired through `hodl init --keyring` / `hodl restore --keyring` for
  opt-in on creation, and a new `hodl keyring remove [name]` subcommand for
  opt-out. Lock screen tries a keyring auto-unlock before showing the password
  prompt and self-recovers by re-storing after a manual unlock if the entry was
  wiped out-of-band. Per-wallet sidecar `<name>.meta.toml` carries the
  `keyring: bool` flag — missing file returns default, so pre-feature wallets
  keep working unchanged. Zeroize discipline preserved on every exit path.
  Closes #17.
- Per-row spinner in the Addresses sub-view. Rows whose balance is still being
  fetched render with `hjkl_ratatui::spinner::frame()` in the confirmed/pending
  columns and a dimmed style; rows backed by a completed fetch show the final
  number. Live in-flight set is driven by new `ScanEvent::AddressDiscovered` /
  `ScanEvent::AddressCompleted` events emitted from the streaming scan worker.
  Closes #5.

### Fixed

- Electrum smoke CI workflow: `cargo run --example` now passes
  `-p hodl-chain-bitcoin` so the example resolves outside the default-run
  package, and the issue title uses `wc -l` instead of `grep -c | echo 0` to
  avoid embedding a stray newline (`Electrum smoke: 0\n0 endpoint(s) down`).
  Defensive fallback issue title surfaces when the smoke binary itself fails to
  produce FAIL lines.

### Docs

- Endpoint retention policy documented in `default_chains()`
  (`crates/hodl-config/src/config.rs`) — defaults stay in even when smoke flags
  them down; `try_endpoints` handles failover. See #19 for the full policy.

## [0.5.0] - 2026-05-05

### Fixed

- NAV send no longer attempts a zero-fee broadcast when `blockchain.estimatefee`
  returns ≤ 0. Defensive fallback to navcoin-js's default of 100 sat/vByte
  (100,000 sat/kB), with a warn-level trace recording the upstream value. Other
  Bitcoin-family chains have no canonical fallback and now hard-error rather
  than silently attempting a zero-fee tx. Closes #4.

### Added

- EVM (Ethereum + BSC) multi-account scan. Walks `m/44'/60'/N'/0/0` from N=0
  until `gap_limit` consecutive empty accounts (matches the BTC family
  convention, adapted for the EVM single-address-per-account model). Account 0
  is always reported. Per-account ERC-20 token balances are fetched and rendered
  under each non-empty account. Closes #7.

- ERC-20 token balance reads on Ethereum + BSC summary cards. Configure via
  `[[chains.ethereum.tokens]]` (or `[[chains.bsc-mainnet.tokens]]`) in
  `~/.config/hodl/config.toml`:

      [[chains.ethereum.tokens]]
      address = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
      symbol = "USDC"
      decimals = 6

  Each tagged token's `balanceOf(holder)` is read via `eth_call` against the
  configured RPC and rendered as an additional row under the native balance.
  Per-token failures surface inline rather than aborting the whole scan. Closes
  #9.

## [0.4.0] - 2026-05-05

### Added

- Daily Electrum endpoint smoke CI (`.github/workflows/smoke.yml`) probes every
  curated default endpoint with a TLS connect + `server.version` call. Files a
  GitHub issue (label: `smoke`) when any endpoint fails; the issue is updated in
  place on subsequent failures rather than spamming new issues. Closes #10.
- Alpine .apk packaging pipeline (release CI builds .apk in `alpine:latest` and
  uploads it as a release asset; install with
  `apk add --allow-untrusted hodl-*.apk`).
- Homebrew tap auto-publish for `hodl` on tag push. New
  `pkg/homebrew/hodl.rb.in` template + `brew-tap` job in `release.yml` renders
  the formula with the just-uploaded macOS sha256s and pushes it to
  `kryptic-sh/homebrew-tap`. Install with `brew install kryptic-sh/tap/hodl`.
- TUI overlay for TOFU fingerprint mismatch — review pinned vs presented and
  choose Trust new / Stay pinned / Abort without leaving the app. Defaults to
  fail-closed (Abort is the default-selected button; Enter does not silently
  trust). Triggered from Accounts/Addresses scan and from Send build/broadcast
  retries. Closes #6.

## [0.3.1] - 2026-05-05

### Fixed

- **Send screen redraws on every loop iteration.** Form input felt laggy because
  the Send event loop only redrew on phase changes or event-poll timeouts;
  keystrokes handled by the form fell through without triggering a redraw, so
  echo lagged up to ~250 ms (the idle event-poll wait). The draw call is now
  hoisted to the top of every iteration — single unconditional render covers
  both spinner animation and post-event echo paths uniformly, matching the
  `lock.rs` loop structure.

### Changed

- **Spinner refactor: drop local `Spinner` widget for
  `hjkl_ratatui::spinner::frame()`.** The local braille `Spinner` in
  `hodl-tui::spinner` (per-instance frame counter + manual `tick()` calls) is
  removed in favour of the wall-clock-derived `frame()` from `hjkl-ratatui`.
  Caller cadence no longer affects animation rate by construction — eliminates
  the class of bug where event-loop bursts (mouse moves, fast key repeat) sped
  the spinner up. Drops ~165 lines of state plumbing across `lock.rs` /
  `account.rs` / `send.rs`; shrinks `Phase::Building` and `Phase::Broadcasting`
  tuples in `send.rs` by one element each.

- **TOFU cert pinning for Electrum TLS connections.** The previous
  `AcceptAnyServerCert` verifier (which accepted any TLS cert silently) is
  replaced with trust-on-first-use (TOFU) pinning, matching the default
  behaviour of Electrum desktop and Sparrow. On the first TLS connection to a
  given `host:port`, the SHA-256 fingerprint of the server's leaf certificate is
  recorded in `<data_root>/known_hosts.toml`. Subsequent connections to the same
  endpoint verify the fingerprint matches the saved value. A mismatch is treated
  as a **fatal, non-retryable security signal** (`Error::TofuMismatch`): the
  scan fails immediately with a message naming both the pinned and presented
  fingerprints, and the status line shows
  `scan failed: <chain>: connect: TOFU mismatch for <host:port> …`. The retry
  loop in the scan worker does **not** attempt a different endpoint on a TOFU
  mismatch — that would silently hide a potential MitM. CA bundle validation is
  intentionally omitted: Electrum servers overwhelmingly use self-signed certs
  that would be rejected by any CA bundle. TOFU provides the correct wallet
  trust model. New `hodl-config::KnownHosts` type manages the persistent pin
  store with atomic (temp-file + rename) saves. The `known_hosts.toml` file is
  never written on first load if it does not exist — it is created only when a
  new pin is established. `connect_tls` and `connect_tls_via_socks5` now return
  `(ElectrumClient, Option<String>)` — `Some(fp)` signals a new pin was
  established (caller must save). The `known_hosts` store is loaded once at
  `App::new_*` and shared via `Arc<Mutex<KnownHosts>>` across all scan threads
  and the send pipeline.

  **Recovering from a mismatch:** verify whether the server operator rotated
  their TLS certificate intentionally (e.g. cert renewal). If the rotation is
  legitimate, remove the stale entry from `known_hosts.toml` and reconnect — the
  new fingerprint will be pinned automatically. If you did not expect a cert
  change, investigate before reconnecting (potential MitM).

- **Send build/broadcast retry on transient network failures.** Both the build
  phase (`estimate_fee` + `build_send`) and the broadcast phase now retry up to
  3 times on transient network errors (`Network` / `Io` / `Endpoint`). Each
  retry calls `ActiveChain::from_chain_id` again, which re-shuffles the endpoint
  list via `try_endpoints`, so successive attempts contact different servers.
  `Codec` / `Chain` / `Config` errors and `TofuMismatch` remain fatal and do not
  retry.

  Broadcast is now structured as **sign-once-then-retry-broadcast**:
  `ActiveChain::sign_and_broadcast` is split into `sign_only` (local, no network
  — runs once, seed is zeroized immediately after) and `broadcast_only` (network
  — runs in the retry loop with the cached `SignedTx` cloned per attempt). This
  means a transient broadcast failure (peer drops mid-write, TLS reset, etc.)
  actually re-broadcasts the same signed bytes against a fresh endpoint instead
  of giving up after the first network blip — which is the dominant transient
  failure mode for sends.

  The status spinner during building and broadcasting gains an `(attempt N/3)`
  suffix on the second and third attempts, matching the existing scan UX (worker
  publishes the current attempt via `Arc<AtomicU32>`). After all attempts are
  exhausted the error reads `all 3 endpoints failed — last: <reason>`.

  Shared retry primitives (`AttemptResult`, `classify`, `MAX_ATTEMPTS`) are
  extracted from `account.rs` into a new `hodl-tui::retry` module consumed by
  both `account.rs` and `send.rs`. Zeroize discipline is preserved: the seed
  reference stays live across build retries (no extra copies per attempt), and
  `broadcast_thread` zeroizes `payload.seed` immediately after `sign_only`
  returns — so the broadcast retry loop never holds a live seed.

- **Streaming wallet scan with live summary updates.** The Accounts summary card
  now updates incrementally as each used address is discovered, instead of
  showing only a spinner for the full scan duration.
  `BitcoinChain::scan_used_addresses_streaming` adds a
  `&mut dyn FnMut(&UsedAddress)` callback fired on every used address before
  continuing the gap walk; `scan_used_addresses` becomes a thin no-op wrapper.
  The TUI background worker sends `ScanEvent::Used` per discovery and
  `ScanEvent::Done` on completion; `AccountState` accumulates a `partial_scan`
  from `Used` events so the card shows live confirmed/pending/total balances and
  running used-address count (with the spinner frame inline) throughout the
  scan. The status line reads `<chain> · scanning N used so far ⠋` during the
  walk. The Addresses sub-view (`d`) remains gated on scan completion — it opens
  a post-scan snapshot, not the partial accumulator.

### Added

- **AUR auto-publish for `hodl-bin` on tag push.** Mirrors the working hjkl-bin
  pipeline. New `pkg/aur/PKGBUILD-bin.in` template (no `depends=` — hodl is pure
  terminal), shipped to the AUR repo alongside `LICENSE` and a `.gitignore` that
  keeps the AUR working tree clean. Release matrix gains
  `aarch64-unknown-linux-gnu` (zigbuild glibc 2.28) so the PKGBUILD can declare
  both arches. New `aur-bin` job runs after the build matrix in
  `archlinux:latest`, fetches the just-uploaded sha256 sidecars off the release,
  renders the PKGBUILD, generates `.SRCINFO` via `makepkg` as a non-root builder
  user, and pushes to `ssh://aur@aur.archlinux.org/hodl-bin.git`. No-op if the
  AUR head already matches.

- **Per-chain decimal precision.** New `ChainId::decimals() -> u32` method in
  `hodl-core` returns the chain's atomic-unit decimal count (8 for BTC family,
  18 for ETH/BSC, 12 for Monero). Replaces hardcoded `1e8` / `100_000_000`
  scales in the TUI: amount-formatting helpers (`account.rs::format_sats` and
  `addresses.rs::format_atoms`) are consolidated into a new
  `hodl_tui::format::format_amount(atoms: u64, chain: ChainId)` that picks
  decimal width per chain, and `send.rs::chain_amount_atoms` uses
  `chain.decimals()` instead of a hand-rolled match. Foundation for multi-row
  EVM/Monero scan displays — at the cost of a u64 ceiling on amounts (ETH wei
  needs u128, deferred alongside `BalanceSplit` widening).

- **Send-screen address-book picker.** While focused on the recipient field in
  Normal mode, **Ctrl+B** opens a centred picker overlay listing saved contacts
  whose `chain` matches the active send chain (other chains' contacts are
  filtered out — an ETH contact will not appear in a BTC send). Selecting a
  contact writes its address into the recipient field and closes the overlay;
  `Esc` cancels with no change. If no contacts match the active chain a yellow
  flash on the form footer reads `no contacts for <Chain>`. Picker reuses the
  same `hjkl-picker` overlay style as the chain switcher and wallet switcher;
  the new `ContactPickerSource` shows `<label> — <short address>` per row
  (middle-truncated for addresses >16 chars) and matches against the full
  address for fuzzy search.

- **Streaming Addresses sub-view.** Pressing `d` on the Accounts screen now
  opens the Addresses table immediately as soon as **any** used address has been
  discovered — either from a completed scan or from the in-flight partial
  accumulator — instead of being gated on scan completion. The background scan
  worker keeps running while the sub-view is open: the Addresses screen polls
  the same `ScanEvent` channel as the Accounts screen, so each new used address
  appears in the table within ~80 ms of being discovered. Architecture change:
  `Screen::Addresses` is now a struct variant holding both the `AddressesState`
  (data-less — just chain identity, BIP-44 purpose, SLIP-44 coin, and table
  cursor) and the live `Box<AccountState>`. The previous `accounts_stash` field
  on `App` is gone — `AccountState` now moves directly between
  `Screen::Accounts` and `Screen::Addresses` and back. `addresses::draw` takes
  the live `&WalletScan` per call and re-derives path strings from
  `(chain, change, index)` on the fly. Selection is clamped on each draw so
  streaming inserts can't leave the cursor past the end. Title shows
  `Addresses — <chain>  (live)` with cyan border while scanning; switches to
  green border once the scan completes. Footer reads `… • streaming live` during
  scan. Completed scans are still persisted to the on-disk cache from the
  Addresses branch (same logic as the Accounts branch).

- **Encrypted on-disk scan cache + `R` resync keybind.** Scan results
  (`WalletScan`) are now persisted per-wallet, per-chain at
  `<data_root>/cache/<wallet_name>/<ticker>.cache`. Each file is a
  ChaCha20-Poly1305 blob whose key is derived as
  `SHA-256("hodl-cache-v1\0" || seed)` — the seed is already 512 bits of
  high-entropy material from BIP-39 PBKDF2-HMAC-SHA512, so no Argon2 cost is
  paid (the unlock step paid it once for the seed). New `hodl_wallet::cache`
  module ships generic `encrypt` / `decrypt` / `derive_cache_key` helpers;
  `UnlockedWallet::cache_key()` wraps the derivation. New
  `hodl_tui::scan_cache::ScanCache` manages an in-memory
  `HashMap<ChainId, Arc<WalletScan>>` hydrated from disk on unlock and
  zeroized + dropped on lock (cache key included). Lookups are O(1) on the UI
  thread; writes go through atomic temp-file + rename. On unlock the Accounts
  summary card is now primed instantly from the cached snapshot while a
  background resync runs transparently — the status line reads
  `<chain> · refreshing  ⠋` instead of the cold-scan
  `<chain> · scanning N used so far`. New `R` (Shift+r) keybind on the Accounts
  screen forces a full from-scratch scan ignoring the cache; the freshly
  completed scan overwrites the on-disk blob via `ScanCache::put` after
  `ScanEvent::Done`. `BalanceSplit`, `UsedAddress`, and `WalletScan` now derive
  `Serialize` / `Deserialize` so they can be round-tripped through TOML inside
  the encrypted blob.
- **Persistent debug log at `<data_root>/hodl.log`.** All `tracing` events are
  appended to a sync-written, no-ANSI log file under the data directory so
  post-crash review is possible even after the alt-screen tears down. Default
  filter is `info,hodl*=debug` (override with `RUST_LOG`). When stdout is
  **not** a TTY (piped/CI), events are also tee'd to stderr; when stdout is a
  TTY the TUI owns the terminal and the file is the only sink (extra stderr
  writes would corrupt the alt-screen frame). Log file is opened for append, so
  logs accumulate across runs.
- **Addresses sub-view (`d` from Accounts screen).** Pressing `d` on the
  Accounts screen (once a scan is complete and at least one used address exists)
  opens a new read-only `Addresses` screen backed by the cached `WalletScan` —
  no network round-trip. The table shows every used address with its derivation
  path, type (`recv` / `chg`), confirmed balance, and pending balance. `j`/`k`
  navigate the list; `g`/`G` jump to first/last; `q`/`Esc` returns to the
  Accounts screen restoring the cached scan; `?` opens the help overlay. Mouse
  scroll moves the selection one row per event. The `AccountState` is stashed on
  `App` while the Addresses screen is open and restored on close so no re-scan
  is triggered. `ActiveChain::path_with_change(account, change, index)` added to
  produce change-aware BIP-44 path strings; the existing `derivation_path` now
  delegates to it with `change=0`.

- **`hodl-chain-bitcoin`: wallet-scan data layer with BIP-44 gap-limit walker.**
  New public API in `hodl-chain-bitcoin`:
  - `BalanceSplit` — confirmed/pending balance pair in sats with `total()` and
    `is_zero()` helpers.
  - `UsedAddress` — a single address discovered during a gap-limit scan (index,
    change chain, address string, `BalanceSplit`).
  - `WalletScan` — result of a full two-chain scan: `used: Vec<UsedAddress>`,
    `total: BalanceSplit`, and per-chain highest-index diagnostics.
  - `BitcoinChain::scan_used_addresses(seed, account, gap_limit)` — walks both
    the receive (change=0) and change (change=1) chains, querying Electrum for
    history count and balance at each derived address, stopping each chain after
    `gap_limit` consecutive unused addresses. Returns `WalletScan`.
  - `ElectrumClient::get_history_count(scripthash)` — thin wrapper over
    `scripthash_get_history` returning just the entry count; used by the scanner
    to avoid allocating the full history vector per address.
  - `ElectrumClient::new_unconnected()` — panicking null-transport client for
    derivation-only use-cases (no Electrum dial).

### Changed

- **Accounts screen redesigned as a per-chain summary card.** The previous 5-row
  address table is replaced by a centred summary card showing confirmed balance,
  pending balance, total balance, used-address count, and gap limit for the
  selected chain. While the background scan runs, the card body shows
  `scanning… ⠋` in cyan and the status line reads `<chain> · scanning…`. After
  the scan completes the status shows `<chain> · synced N/N used` in green; on
  failure it shows `<chain> · scan failed: <err>` in red. The `d` keybind now
  triggers `OpenAddresses` (routing wired in Step C). Mouse-scroll on the
  accounts table removed (no table). `j`/`k` keybinds removed. `S` (settings) is
  no longer blocked while scanning. Receive address is picked as the first used
  receive-chain address from the scan, falling back to derived index 0.

- **Endpoint selection is randomised with automatic fail-over.**
  `ActiveChain::from_chain_id` now shuffles the configured endpoint list per
  `ChainId` and tries each candidate in turn until one connects. Failed servers
  are skipped for the remainder of that connection attempt so a dead endpoint
  can't block a working one further down the list. Applies to Electrum (BTC
  family), JsonRpc (EVM), and LWS (Monero).

- **Spinner extracted into reusable `Spinner` widget** (`hodl-tui::spinner`) —
  `SPINNER_FRAMES`, `tick()`, `current()`, and `draw()` are now shared across
  all screens. `lock.rs` migrated from inline `spinner_frame: usize` + literal
  frame array to `Spinner`; behaviour is identical.

- **Account loading is now off-thread** — `start_load` spawns a background
  thread that opens the Electrum/RPC connection, derives 5 addresses, and
  queries balances. The event loop polls `pending_load.try_recv()` at 80 ms
  intervals while loading; the animated `loading accounts… ⠋` spinner replaces
  the former static placeholder. Navigation keys that require loaded rows
  (`r`/`s`/`b`/`S`/`p`) are suppressed during load; `q` and Ctrl-C/D always
  work. Seed bytes are zeroized in the thread before exit. Chain-switch and
  screen-return paths (`ChainSwitched`, address book, receive, send, settings)
  all call `start_load` instead of the old synchronous `load_accounts`.

- **Send build + broadcast are now off-thread** — submitting the Send form
  transitions to `Phase::Building` (spawns a thread for `estimate_fee` +
  `build_send`), then `Phase::Broadcasting` (spawns a thread for
  `sign_and_broadcast`). Each phase shows an animated `building… ⠋` /
  `broadcasting… ⠋` spinner at 80 ms cadence. Tab/Enter are blocked during both
  phases to prevent double-submit; Ctrl-C/D still quits. Seed bytes are zeroized
  in both threads before exit.

### Fixed

- **NavCoin generates legacy P2PKH (`N…`) addresses, not bech32.** The previous
  default of Bip84 produced `nav1q…` addresses that were unspendable:
  navcoin-core (verified against 7.0.3 and master 2026-05-04) has no
  `Bech32HRP()` method on `CChainParams` and no `bech32_hrp` field —
  bech32/segwit is unimplemented in upstream. `default_send_purpose(NavCoin)`
  now returns `Bip44`; `validate_purpose` rejects Bip49/84/86 for NAV; the TUI
  recipient validator accepts only legacy P2PKH base58check (`N…`) for NavCoin;
  placeholder text changed from `nav1q…` to `N…`. Existing wallets that derived
  `nav1q…` addresses should re-derive — no funds were ever spendable to those
  addresses.

- **Vault unlock no longer freezes the TUI** — argon2id KDF runs on a background
  thread; the lock screen shows a `decrypting… ⠋` spinner during the ~1–2 s wait
  instead of hanging with no feedback.
- **Mouse wheel now scrolls one row per tick** on the accounts table and address
  book list — previously mouse capture was disabled, so the terminal emulator
  translated wheel ticks into repeated arrow-key sequences whose speed varied
  across terminals and could jump multiple rows per click. Mouse capture is now
  enabled (`EnableMouseCapture` / `DisableMouseCapture`) and each
  `ScrollUp`/`ScrollDown` event maps to exactly one `move_selection(±1)` call.

### Added

- **Contextual help overlay (`?` / `F1`) per screen** — every TUI screen now
  exposes a `help_lines() -> Vec<(String, String)>` method listing its actual
  keybindings. Pressing `?` (or `F1` on form-input screens where `?` can be
  typed) opens a centred, scrollable two-column overlay (`key | description`)
  drawn on top of the active screen. `Esc`, `q`, or `?` closes it; `j`/`k` /
  `↓`/`↑` scroll; `g`/`Home` jumps to top; `G`/`End` to bottom. Implemented in
  new module `hodl-tui::help` (`HelpOverlay`, `HelpAction`). Lock, Accounts,
  AddressBook, and Receive screens use `?`; Send and Onboarding use `F1` so `?`
  remains typeable in form fields. Help lines are modal-aware: Send returns
  form-edit binds in Insert mode and navigation binds otherwise; Onboarding
  returns Confirm-pane binds during the mnemonic-confirmation gate.

- **`cargo-deny` in CI** — strict gate on advisories, licenses, bans
  (multiple-versions, wildcards), and sources. Workspace `toml` bumped from
  `0.8` to `1` to match `hjkl-config` and collapse the
  `winnow`/`toml_datetime`/`serde_spanned` duplicate-dep cluster.
  Intra-workspace path deps now carry an explicit `version = "0.3"` so they no
  longer trigger the wildcard-deny rule.

- **Bip49 (P2SH-P2WPKH) signing for LTC/NAV wrapped-segwit addresses** in
  `hodl-chain-bitcoin`. New helpers: `p2sh_p2wpkh_redeem_script`, `p2sh_script`,
  `sign_inputs_p2sh_p2wpkh`, `p2sh_scripthash`. Each input gets
  `scriptSig = pushdata(redeemScript)` and a 2-item witness stack
  `[sig||hashtype, pubkey]`. `sign_multi_source` dispatches to the new signer
  for `Purpose::Bip49`; `decode_address_to_script` decodes P2SH base58check
  addresses and validates the `p2sh_prefix` version byte; `scripthash_for`
  distinguishes P2SH from P2PKH by version byte. `compute_sighash` no longer
  errors on `Bip49` — uses BIP-143 sighash (same scriptCode as native P2WPKH).

- **Legacy P2PKH signing** in `hodl-chain-bitcoin`: pre-segwit sighash for
  BTC-family chains (DOGE, NAV-via-Bip44, LTC-via-Bip44) plus BCH's
  BIP-143-shaped FORKID sighash (SIGHASH_ALL | SIGHASH_FORKID = 0x41). New
  helpers: `legacy_p2pkh_sighash`, `bch_sighash`, `compute_sighash` dispatcher,
  `p2pkh_script_sig`, `p2pkh_script`, legacy tx serialization
  (`serialize_unsigned_tx_legacy`, `serialize_signed_tx_legacy`) with no segwit
  marker/flag and a scriptSig per input. `sign_inputs_legacy_p2pkh` orchestrates
  per-input signing into a final non-segwit transaction.
- `BitcoinChain::default_send_purpose(chain_id)` picks the right derivation
  purpose per chain: `Bip44` for DOGE and BCH (segwit not deployed); `Bip84` for
  everything else in the BTC family.
- `cashaddr::decode_p2pkh_cashaddr` — decode a CashAddr P2PKH address to its
  20-byte pubkey hash (with checksum verification). Needed for BCH UTXO lookup
  and recipient script construction.
- `electrum::p2pkh_scripthash` — Electrum scripthash for a P2PKH scriptPubKey.
  Enables UTXO queries for legacy (base58check and CashAddr) addresses.
- `BitcoinChain::scripthash_for` now handles bech32 P2WPKH, CashAddr P2PKH, and
  legacy base58check P2PKH — all three address families used across the
  BTC-chain family.
- LTC / DOGE / BCH / NAV send dispatch in `active_chain.rs` is no longer gated —
  every BTC-family chain has a working `build_send` / `sign_multi_source` path.

### Fixed

- **Wrong-chain address protection in `decode_address_to_script`** — the signer
  now validates legacy P2PKH addresses against the active chain's `p2pkh_prefix`
  byte (and CashAddr against the chain's HRP). Previously, sending DOGE to a BTC
  `1…` address would silently encode the wrong scriptPubKey and burn the funds.
  Now returns `Error::Codec` naming the expected chain.
- **TUI recipient validator accepts legacy + CashAddr addresses** for the chains
  that need them. Bitcoin / LTC / NAV / BTC-testnet accept bech32 segwit-v0
  (preferred) or legacy P2PKH base58check; DOGE accepts only legacy P2PKH; BCH
  accepts only CashAddr. The previous validator demanded bech32 for the entire
  BTC family, which silently blocked send for DOGE/BCH/legacy-BTC even though
  the chain crate supported them.
- **Multi-source UTXO**: Bitcoin send now aggregates UTXOs across every funded
  address in the gap-scan, coin-selecting across the merged pool. Closes the
  v0.2.0 deferred item where wallets with funds spread over multiple derived
  addresses hit "insufficient funds" with enough total balance. New API:
  `BitcoinChain::build_tx_multi_source` + `sign_multi_source` with `InputHint`
  per input.
- **RBF (BIP-125)**: opt-in checkbox on the send screen. When enabled, every
  input's sequence is `0xfffffffd` (RBF-signaling); otherwise `0xffffffff`
  (final). Default is off — explicit user choice.
- **Chain-aware TUI dispatch**: new `hodl_tui::active_chain::ActiveChain` enum
  (Bitcoin / Ethereum / Monero) wraps the per-chain crates with a uniform
  `derive` / `balance` / `build_send` / `sign_and_broadcast` surface. Factory
  `from_chain_id(id, config)` picks the right `NetworkParams` + endpoint type
  based on the user's config and Tor toggle. Account screen now re-derives rows
  when the chain picker flips selection — the picker is no longer decorative.
- ETH send wired end-to-end through the TUI. Recipient validator switches to
  EIP-55 for Ethereum / BSC.

### Changed

- `BitcoinChain::new` defaults `purpose` per-chain via `default_send_purpose`
  instead of always `Bip84`. Override via `with_purpose` if you need a
  non-default path (e.g. Bip44 on LTC for legacy addresses).
- Send TUI passes `(account, total_balance)` to the chain instead of a single
  `(address, index)` pair. Account screen rebinds Send accordingly.
- `account::AccountAction::OpenSend` carries `chain: ChainId` so the Send screen
  builds the right chain. `send.rs` no longer hardcodes `BITCOIN_MAINNET`. The
  3× `BitcoinChain::new` reconnect dance in `try_submit` is gone — `ActiveChain`
  owns the connection.
- Recipient validation is per-chain (`validate_recipient(s, chain_id)`). Bitcoin
  family: bech32 segwit v0. Ethereum / BSC: EIP-55 hex. Monero: gated "not
  implemented".

## [0.3.0] - 2026-05-04

Chain enum reshape + curated default Electrum endpoints. Two breaking changes
(`ChainId::Navio` → `NavCoin`, drop BSV + XEC) plus the first shipped server
list — wallet now works out of the box for the BTC family without a hand-written
`config.toml`.

### Changed

- **BREAKING:** rename `ChainId::Navio` → `ChainId::NavCoin` (ticker `NAV`,
  display "NavCoin"). What v0.2.0 shipped as "Navio" was actually NavCoin
  network params (P2PKH prefix 0x35 → "N", SLIP-44 130). Bech32 HRP corrected
  from `"navio"` to `"nav"`. Default Electrum ports moved to 40001 / 40002 to
  match upstream electrumx-NAV. `NetworkParams::NAVIO_MAINNET` →
  `NAVCOIN_MAINNET`. The newer **Navio** chain (Navio-project, distinct fork) is
  deferred to a future release as a sibling `NetworkParams` record.

### Added

- Curated default Electrum endpoint list ships in `Config::default()` for every
  BTC-family chain (BTC mainnet + testnet, BCH, LTC, DOGE, NAV). Five TLS-only
  servers per chain. Sourced from the `1209k.com/bitcoin-eye` reliability
  monitor on 2026-05-04 (NavCoin servers from upstream). The wallet still does
  not phone home on its own — endpoints are only contacted when the user opens
  accounts / receive / send. EVM (ETH/BSC) and Monero remain endpoint-empty by
  default: EVM needs a per-user API key and Monero LWS leaks the view key to the
  operator (privacy-conservative default = self-host).
- `Config::load` now merges user `[chains.X]` overrides **per chain key** over
  the curated defaults: writing your own `[chains.bitcoin]` only replaces BTC,
  every other chain keeps its default endpoint list. Closes a footgun where a
  bare-bones user config silently dropped every default it didn't restate.

### Removed

- **BREAKING:** dropped Bitcoin SV (BSV) and eCash (XEC). Both sit deep outside
  the CMC top-100 (BSV #113, ~$320M; XEC #167, ~$145M) with little active
  development; carrying their constants + tests was buying nothing. Removed:
  `ChainId::BitcoinSv`, `ChainId::ECash`, `NetworkParams::BITCOIN_SV_MAINNET`,
  `NetworkParams::ECASH_MAINNET`, the per-chain branches in `address.rs` and
  `derive.rs::validate_purpose`, the address-book aliases, and the related
  tests. CashAddr encoder stays for BCH. If demand returns, re-add as
  `NetworkParams` records — the abstraction makes it cheap.

## [0.2.0] - 2026-05-04

End-to-end M2 → M8 release. Ships read + send for Bitcoin and Ethereum, read for
Monero, read paths for the BTC-derivative family (LTC, DOGE, BCH, BSV, XEC,
Navio) and BSC, plus the modal-form TUI past the lock screen and Tor passthrough
across every backend.

### Added

#### Chain support

- New crate `hodl-chain-bitcoin`: Electrum 1.4 client (TCP + TLS via rustls +
  webpki-roots), BIP-44 / 49 / 84 / 86 address derivation (P2PKH, P2SH-P2WPKH,
  P2WPKH bech32, P2TR bech32m with BIP-341 key-path tweak via `k256`), gap-limit
  scan, balance + history read path. Hand-rolled BIP-143 segwit sighash, PSBT v0
  build (segwit-v0 P2WPKH only), greedy coin selection, k256 ECDSA sign,
  broadcast via Electrum. `NetworkParams` records cover Bitcoin mainnet/testnet,
  Litecoin, Dogecoin, Bitcoin Cash, Bitcoin SV, eCash, Navio. CashAddr encoder
  (hand-rolled BCH polymod) for BCH + XEC.
- New crate `hodl-chain-ethereum`: ureq JSON-RPC 2.0 client with a swappable
  `JsonRpcTransport` trait, hand-rolled RLP encoder, EIP-1559 (type-0x02) tx
  build + EIP-155 sign + broadcast. EIP-55 address checksum encode + parse.
  BIP-44 `m/44'/60'/account'/0/index`. `NetworkParams::ETHEREUM_MAINNET` and
  `BSC_MAINNET` (eip155 chain id 56) — BSC reuses the same crate via BEP-44.
- New crate `hodl-chain-monero`: Ledger-compatible BIP-39 → spend/view
  derivation per PLAN
  (`spend = sc_reduce32(keccak256(bip32_at(m/44'/128'/0'/0/0)))`,
  `view = sc_reduce32(keccak256(spend))`) — matches Cake Wallet, Monerujo
  (Ledger seed), Ledger Live; does NOT match monero-wallet-cli / GUI / MyMonero.
  LWS (open-monero-server) client for view-key sync, daemon JSON-RPC for
  `sendrawtransaction`.

#### Core types + config

- `hodl-core` types: `ChainId`, `Address`, `Amount`, `FeeRate`, `TxId`, `TxRef`,
  `SendParams`, `UnsignedTx`, `SignedTx`, `PrivateKeyBytes` (Zeroize), and the
  `Chain` trait per `PLAN.md`. `Chain::derive_private_key` defaults to `Err`;
  chain crates that need it (Bitcoin) override.
- `hodl-config` endpoint registry: per-chain `endpoints` (Electrum / JSON-RPC /
  LWS), `tor`, `lock.idle_timeout_secs`, `kdf` preset. Loader returns in-memory
  defaults on missing file — never auto-writes.
- `hodl-config` address book: separate `address_book.toml`, `AddressBook` /
  `Contact { label, address, chain, note }`, explicit-save semantics,
  missing-file → default.
- `hodl-core::proxy::parse_socks5_url` helper.

#### TUI surfaces

- M2 surfaces in `hodl-tui`: onboarding (create + restore), accounts table with
  chain switcher, receive (terminal QR via `qrcode` half- block encoder + OSC-52
  clipboard yank via `hjkl-clipboard`), settings (endpoint / Tor / KDF /
  lock-timeout). All driven by `hjkl-form` (Form-Normal / Form-Insert modal
  grammar inside every field) and `hjkl-picker` overlays.
- M3 send screen: recipient (bech32 P2WPKH validator) / amount / fee tier
  (Slow=12 / Normal=6 / Fast=2 blocks / Custom sat/vB) / submit. Result pane
  shows the broadcast TxId.
- M8 address book screen: `hjkl-picker` list, `a` add (four-field form), `d` Y/N
  delete confirm. `b` from Accounts opens it.
- M8 multi-wallet switcher: `w` on the lock screen opens an `hjkl-picker` over
  discovered vaults; selecting a wallet always re-locks before opening the new
  one.

#### Transport + Tor

- New Electrum methods: `blockchain.scripthash.listunspent`,
  `blockchain.transaction.broadcast`, `blockchain.transaction.get`.
- Tor SOCKS5 passthrough on every backend. Enabled via `tor.enabled = true` +
  `tor.socks5 = "socks5://127.0.0.1:9050"` in config. Wired in Electrum (TCP +
  TLS via `socks = "0.3"`), ETH/BSC JSON-RPC and Monero LWS + daemon RPC (via
  ureq's `socks-proxy` feature).
- `hodl-wallet::storage::list_wallets` enumerates `.vault` stems for the
  multi-wallet picker.

#### CLI

- `hodl init` now drops into the modal-form onboarding TUI instead of the
  line-prompted flow. New `hodl restore` subcommand fires the restore flow
  directly.

#### Workspace deps

- `hjkl-form = "0.3"` (with `crossterm` feature), `hjkl-ratatui = "0.3"`,
  `hjkl-picker = "0.3"`, `hjkl-clipboard = "0.4"`, `qrcode = "0.14"`,
  `bech32 = "0.11"`, `bs58 = "0.5"` (with `check`), `rustls = "0.23"`,
  `webpki-roots = "0.26"`, `k256 = "0.13"`, `tiny-keccak = "2"`,
  `curve25519-dalek = "4"`, `base58-monero = "2"`, `socks = "0.3"`. `ratatui`
  bumped 0.28 → 0.30 and `crossterm` 0.28 → 0.29 to align with `hjkl-ratatui`.

### Changed

- `hodl-tui::lock` now uses `hjkl-form` for password entry — same Form-Normal /
  Form-Insert grammar as the rest of the TUI. Password is masked on render and
  zeroized on every unlock attempt.
- `hodl_tui::lock::Outcome` gains `Unlocked(UnlockedWallet)` so the lock screen
  hands the unlocked wallet up to the app loop instead of rendering an M1
  placeholder. The placeholder unlocked screen and manual `l` lock toggle are
  gone.
- Lock auto-timeout reads `Config.lock.idle_timeout_secs` at startup;
  `DEFAULT_IDLE_TIMEOUT` (5 min) is now a fallback only used when config load
  fails or the value is 0.
- Account screen: `s` opens Send for the focused address; settings rebinds to
  `S`; `b` opens the address book.
- `Chain` trait gains `derive_private_key(seed, account, change, index)` with
  default `Err` impl. `BitcoinChain` overrides.

### Deferred (post-v1 / future work)

- Legacy P2PKH and wrapped-segwit (P2SH-P2WPKH) input signing.
- BCH / XEC send (sighash variants not implemented).
- RBF / fee bumping.
- Multi-source-address UTXO aggregation (send uses one source address).
- Monero ring signatures, bulletproofs, stealth addresses, subaddresses, native
  25-word seed import. xNAV blsCT shielded spends for Navio.
- ETH ERC-20 / BEP-20 token support, history (needs an external indexer).
- Real-network integration tests (all transport is mocked).
- Send-screen address-book picker integration.
- Price feed, packaging (deb / brew / scoop).

## [0.1.2] - 2026-05-03

### Fixed

- Release workflow now adds the matrix target std explicitly via
  `rustup target add` after the `dtolnay/rust-toolchain` step. The action's
  `targets:` input was not actually adding `x86_64-apple-darwin` std on the
  arm64 macOS runner — `rustup toolchain install` saw the toolchain as
  already-installed and skipped the target. The Intel-mac binary failed to build
  in 0.1.0 and 0.1.1 as a result.

## [0.1.1] - 2026-05-03

### Fixed

- Release workflow now skips the `cargo fmt --check` and `cargo clippy` steps in
  the build matrix — those run in CI on every push to main. The redundant Clippy
  step was failing on `x86_64-apple-darwin` (target std issue), which prevented
  the Intel-mac binary from being published in 0.1.0. Aligns with the canonical
  sqeel / hjkl release.yml pattern (build-only).

## [0.1.0] - 2026-05-03

### Changed

- `hodl --help` now shows ASCII-art branding plus the package version inline in
  the long-form help. `--version` continues to print the version on its own.
  Mirrors the cross-project CLI standardization.
- **Vault path resolution migrated to `hjkl-config` 0.2 (XDG-everywhere).**
  `hodl_wallet::storage::default_data_dir()` now routes through
  `hjkl_config::data_dir("hodl")` instead of
  `directories::ProjectDirs::from("sh", "kryptic", "hodl")`. macOS users move
  from `~/Library/Application Support/sh.kryptic.hodl/wallets/` to
  `~/.local/share/hodl/wallets/`. Windows users move from
  `%APPDATA%\kryptic\hodl\data\wallets\` to `~/.local/share/hodl/wallets/`.
  Linux paths unchanged. Replaced `directories` workspace dep with
  `hjkl-config = "0.2"`.

### Added

- CLI smoke tests: `--version` returns `CARGO_PKG_VERSION`, long-form help
  contains the ASCII art and the version.

## [0.0.2] - 2026-04-26

### Added — M1 wallet core

- BIP-39 mnemonic generation (12 / 24 words, English wordlist) and parsing with
  strict word-count validation.
- BIP-39 seed derivation (PBKDF2-HMAC-SHA512, 2048 iters, optional passphrase).
- BIP-32 hierarchical deterministic key derivation via the `bip32` crate; master
  key from 64-byte seed, hardened + non-hardened child derivation, BIP-44 path
  helper (`m/44'/coin'/account'/change/index`).
- Encrypted vault file format
  `magic("HODLVLT\0") | version(2) | argon2_params(16) | salt(16) | nonce(12) | ciphertext | tag(16)`.
  Argon2id KDF (default `m=64 MiB, t=3, p=1`), ChaCha20-Poly1305 AEAD with the
  full header bound as associated data.
- `hodl_wallet::Wallet` / `UnlockedWallet` API: vault create / open / unlock,
  derivation through to `XPrv`, `Zeroize` / `ZeroizeOnDrop` discipline on all
  seed-bearing types.
- Vault storage under `$XDG_DATA_HOME/hodl/wallets/<name>.vault` via
  `directories::ProjectDirs`.
- Ratatui lock screen (`hodl-tui`) with masked password entry, error feedback,
  manual lock, and idle auto-lock (default 5 minutes).
- `hodl init` and `hodl unlock` CLI subcommands (binary crate `hodl`).

### Tests

- BIP-39 Trezor vectors (5 entries, 12-word + 24-word, with `TREZOR` passphrase)
  — round-trip mnemonic and 64-byte seed.
- BIP-32 vectors 1 and 2 (master + interior derivation paths) against canonical
  `xprv` strings.
- Vault round-trip, wrong-password rejection, ciphertext tamper rejection,
  header (AAD) tamper rejection, deterministic encrypt with fixed salt + nonce,
  magic-byte rejection, KDF-params byte round-trip.
- Wallet create / open / unlock round-trip and overwrite / missing-vault guards.
  All disk activity uses `tempfile::TempDir`.

### Notes

- `hjkl` integration is intentionally deferred; the workspace
  `[patch.crates-io]` block is staged but unused. Lock-screen input goes through
  plain `crossterm` + `ratatui` for M1.

## [0.0.1] - earlier

- Workspace scaffold (M0): crates, CI lint/build/test on Linux.

[Unreleased]: https://github.com/kryptic-sh/hodl/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.8.0
[0.7.1]: https://github.com/kryptic-sh/hodl/releases/tag/v0.7.1
[0.7.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.7.0
[0.6.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.6.0
[0.5.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.5.0
[0.4.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.4.0
[0.3.1]: https://github.com/kryptic-sh/hodl/releases/tag/v0.3.1
[0.3.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.3.0
[0.2.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.2.0
[0.1.2]: https://github.com/kryptic-sh/hodl/releases/tag/v0.1.2
[0.1.1]: https://github.com/kryptic-sh/hodl/releases/tag/v0.1.1
[0.1.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.1.0
[0.0.2]: https://github.com/kryptic-sh/hodl/releases/tag/v0.0.2
[0.0.1]: https://github.com/kryptic-sh/hodl/releases/tag/v0.0.1
