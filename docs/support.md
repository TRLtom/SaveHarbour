# Support development

SaveHarbour has two halves:

- **Free, now.** The engine (`saveharbour` command line) and the Decky plugin,
  both MIT-licensed. Local discovery, snapshots, automatic backup on game exit,
  restore with a safety copy, verify and garbage collection.
- **Paid, when it ships.** The desktop app and multi-device sync through storage
  you provide, as a one-off purchase. Nothing about it is on sale yet.

Donations are for the first half.

## What donations pay for

- Time spent on the free tier: the part that sells nothing, and so has no other
  income.
- Testing on real hardware. A Deck, a second device, and the time to run each
  panel state and each restore path by hand.
- The small running costs: somewhere to host the landing page, and the domain.

They are not a subscription, and they do not buy priority support. There is no
paid support.

## What donations do not do

**Donations do not unlock paid features.** The paid version is a purchase on
Steam or itch.io when it exists. There is no "donate to unlock", no licence key
sent by email, and no supporter-only build. Keeping that line clean is the point:
donating is a thank-you, not a transaction.

If someone donates and then expects the paid app, the answer is the same as for
everyone else: buy it when it is for sale.

## Where the link appears

One link, in places a user has already chosen to look:

- the landing page footer ([`site/index.html`](../site/index.html), `#support`);
- `.github/FUNDING.yml`, which GitHub shows on the repository;
- the Decky panel, at the bottom, under "About";
- the desktop app's Settings page, under "About".

No modal, no interstitial, no link on the install path, nothing that blocks or
delays a backup or a restore.

## Placeholders

| Item | State |
|---|---|
| Ko-fi (or other) account | `[TOM]` not created. `ko_fi:` in `.github/FUNDING.yml` is `CHANGEME` |
| Landing page URL for `custom:` | `[TOM]` `custom:` points at `CHANGEME.example` until the page is hosted |
| Display name and blurb on the funding page | `[TOM]` write it in the same voice as the README; say what the money is for and that it unlocks nothing |
| Support email for donation questions | `[TOM]` optional; the repo issues page is enough |
| Payment platform fees | `[TOM]` check the current cut before setting a target |

## Tax and records — read before taking a penny

`[TOM]` This is taxable sole-trader income, not a gift in the eyes of HMRC just
because the page calls it a donation. In practice that means:

- **Register for Self Assessment** if not already, and declare the donations as
  turnover on the self-employment pages.
- **Keep records of every payment**: date, amount, platform fee, net received,
  and the platform's statement. Export them monthly; do not rely on the platform
  keeping them.
- **Claim only allowable expenses** (hosting, domain, hardware used for the
  product) and keep receipts.
- **Check the VAT threshold** before crossing it; donations for a free product
  are still sales in the accounts.
- **Keep business and personal money separate** once amounts are more than
  trivial, so the records are defensible.
- If a donation ever comes with a demand for something in return, it is not a
  donation: refund it or treat it as a sale.

`[TOM]` Confirm the above with an accountant before the first payout; this file
is a reminder, not tax advice. The same applies to Steam and itch.io payouts,
which are sales and not donations.
