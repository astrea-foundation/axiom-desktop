# Credits and subscription billing

The development client supports weekly subscription credits, persistent purchased
credit in USD, card funding, crypto funding and explicit automatic card top-up. The
server advertises each available capability; this source does not establish a
live subscription offering.

Open **Account menu → Billing**. The **Balance** at the top is in dollars: free
trial credit plus **Added credit** (purchases and gift codes), with the time it
was last updated. Weekly credits show their next reset and expire without
rollover.
Weekly balances display whole credits while usage retains fractions; a positive
remainder below one displays as **Less than 1**. Money uses fixed precision of
100,000,000 units per dollar; a positive balance below one cent displays as
**Less than $0.01**. Held amounts and usage retain exact fractions.

### Credit values and plan examples

In the [Desktop billing fixture](../apps/desktop/tests/browser/credit-billing.test.ts),
policy `credits-v4` assigns 1,000 micro-USD ($0.001) of reference usage per
credit. At the 1× multiplier, $1 of reference usage consumes 1,000 credits.
One weekly credit equals 1,000,000 allowance units. The separate purchased
balance uses 100,000,000 units per dollar. Desktop displays trial funds in USD.

| Plan in `plans-v3` | Monthly price | Weekly credits | Four grants |
|---|---:|---:|---:|
| Starter | $2.50 | 1,250 | 5,000 |
| Standard | $10 | 5,000 | 20,000 |
| Plus | $25 | 12,500 | 50,000 |
| Max | $100 | 50,000 | 200,000 |

Desktop uses the account's active catalog and pricing policy. Credits refresh
every seven days. A calendar month can include five grants.

While a request is running, its reservation can reduce available dollars below
the posted balance. Billing refreshes and gift redemption still report the valid
available balance during these holds.
Opening Billing shows eligible legacy balances without enrolling the account in
credits. One-time card top-ups retain the account's existing spending authority.
Eligible trial credits are separate. The spending order is weekly, eligible trial,
then added credit (purchased dollars). The two balances are never summed.

A request is charged when it finishes, so its cost can take added credit below
zero. Billing then shows **Owed for past usage**. Weekly credits stay usable;
trial and added credit wait until the next top-up repays the debt. The amount
needed to subscribe or renew from added credit includes it. A debt below one
cent shows as **Less than $0.01**.

Free trials share a configurable budget across all accounts and providers over
the preceding five hours. Once it is full, new trial-funded requests show **Free
trials are currently at capacity** and a check-back time in the computer's own
time zone. In Desktop the notice includes **Upgrade plan**, which opens Balance to
choose a plan or add credit and keep chatting. Existing requests finish
normally; their cost can take the shared spending over the limit and move the
retry time later. Subscription allowance and purchased dollars remain usable
when available and do not contribute to the trial budget. This limit does not
reset your lifetime trial grant or turn it into a recurring allowance.

Plans are billed on the calendar-month billing anniversary while allowance
refreshes every seven days. A month can include five weekly grants. To upgrade a
card plan, choose **Review upgrade in browser** to see and pay the prorated
charge in Account → Subscriptions. Downgrades are scheduled for the next renewal.
**Manage subscription** opens Stripe's payment-method/cancellation portal. Cancelling retains paid
service until its end. A failed renewal does not grant unpaid allowance.
After a subscription is canceled or expires, choose Subscribe to start a fresh
Checkout. Pending subscriptions retain their original operation for resumption.

Choose **Pay from balance** in the plan confirmation to subscribe with added
credit. Review the price, weekly credits, first renewal date and remaining balance
before authorizing the recurring payment. Every month the plan renews at the
agreed price using added credit. If the balance is too low, the plan ends.
**Cancel renewal** stops future debits and keeps already-paid benefits. Use
**Resume renewal** before coverage ends to turn it back on. Balance payments work
while card processing is unavailable, provided any existing card subscription
or submitted checkout has been resolved.

Added credit spends at actual reference API cost: $10 covers $10 of API usage,
independent of model multipliers or changes to subscription-credit value.
Trial grants retain their recorded conversion when pricing changes.

A payment review can pause a balance renewal. Billing keeps the agreed plan,
price and weekly allowance visible even after paid coverage ends. Adding
credit does not restart the subscription. Open **Subscriptions** in the hosted
account to end the plan or explicitly confirm a new period when eligible.
There is no renewal charge during the pause.

**Card** opens hosted Stripe Checkout on `checkout.stripe.com`, which supports
both `/c/pay/` and `/g/pay/` links. **Crypto** offers the configured currencies
and a separate direct Zcash deposit option. Money paid is displayed in USD;
confirmed funding adds the server-verified dollar value to purchased credit. Payment return
links do not prove payment: the server reconciles the original owned record.
If Stripe cannot process a billing request, Desktop displays “The credit card
processor is temporarily unavailable.”
Retry an uncertain operation under the same ID. Card details and billing
credentials stay outside the renderer and conversation.

Saving a card or subscribing leaves automatic top-up off. Enable it only after
choosing the dollar-balance threshold, refill amount, UTC calendar-month cap and saved
card, and accepting the displayed authorization. Refills become eligible when
weekly allowance is exhausted and purchased availability is below the threshold.
Pending/unknown attempts count against the cap, and refunds do not replenish
it. Subscription charges are separate. Turning off prevents new dispatch;
already submitted payments still reconcile. An authentication-required attempt
can be cancelled before replacing its card/authorization.

Billing’s **Usage** section shows the credits and purchased dollars used by settled
requests. It refreshes about every 30 seconds while visible and when the window
regains focus, even if card history is unavailable. A failed usage refresh displays
an error in the section.
For accounts included in a credit denomination reset, totals start at that reset.

The Usage screen separates weekly allowance usage from purchased dollars, with
exact per-model totals. It excludes trial spending from the allowance chart.
When an older API returns mixed trial and allowance rows, Desktop displays the
dollar report until the API can supply the separate figures.
Accounts without weekly plan credits see dollar spending instead. API key reference
cost is separate from credits consumed or cash payments. Week/month reporting
uses the local timezone and calendar boundaries; allowance resets use the
subscription's seven-day schedule.

## CLI and TUI

Account controls require interactive native sign-in. `AXIOM_API_KEY` cannot
authorize these operations. Outputs are bounded, validated JSON. Card/portal
URLs are returned for explicit browser opening; they are restricted to approved
Stripe hosts. Customer Portal session URLs use `/p/session?secret=…` or
`/p/session/…` on `https://billing.stripe.com`.

```sh
astrea billing status
astrea billing plans
astrea billing prices
astrea billing usage --period month --timezone America/Los_Angeles
astrea billing subscribe --id UUID_V4 --plan starter --catalog-version plans-v3
astrea billing change-plan --id UUID_V4 --plan standard --catalog-version plans-v3
astrea billing top-up --id UUID_V4 --amount-cents 1000
astrea billing save-card --id UUID_V4
astrea billing cards
astrea billing portal
astrea billing auto-topup
astrea billing enable-auto-topup --threshold-usd 1.00 \
  --amount-cents 1000 --monthly-cap-cents 3000 --payment-method pm_CARD --consent
astrea billing disable-auto-topup
astrea billing operations
astrea billing check --id OPERATION_UUID
```

Generate a UUID v4 for each new intentional payment/change and retain it to retry
that operation. Use `--help` for owned payment checks, cancellation and other
controls. The TUI `/balance` overlay displays weekly credits and purchased dollars separately
and retains private gift-code redemption and direct deposit details.

## Integration

The [current ACP feature table](acp-compatibility.md#current-feature-versions) lists the negotiated versions.
ACP `billing@7` introduced `_axiom/billing/credits` and `credits@3` with a finite tagged action/result
contract. The native client chooses static API paths and uses a short native
access-token lease. It validates exact credit strings, allocations, dates and
hosted destinations before crossing ACP. Account/runtime generations fence
late replies at the native, SDK, IPC and renderer boundaries. Legacy monetary
contracts are retained; credits are not relabeled as `paidMicrousd`.

`billing@9` adds consented balance-plan purchases and renewal controls to the
same contract. Desktop shows these controls when the sidecar and server
advertise automatic balance renewal.

Older sidecars continue basic funding but need an update for subscription/card
controls. A 404 summary means the server has not enrolled that account; the UI
retains legacy balances. Release qualification still requires the selected
sandbox's real Checkout/SCA/webhook/renewal flows and the promoted installers.
