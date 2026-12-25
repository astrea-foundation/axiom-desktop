import React, { useState } from "react";
import { createRoot } from "react-dom/client";
import { BalanceScreen } from "../../src/renderer/src/components/BalanceScreen";
import { CreditBillingPanel } from "../../src/renderer/src/components/CreditBillingPanel";
import "../../src/renderer/src/index.css";
const updated = () => {};
const refresh = async () => {};
/** `?paid=<microUSD>` opens the whole Billing screen with that added credit; negative is debt. */
const paid = new URLSearchParams(location.search).get("paid");
function Fixture() {
  const [account, setAccount] = useState("account-a");
  if (paid !== null) return <BalanceScreen connected onClose={updated} onRefreshBilling={refresh} onLogin={updated}
    account={{ revision: 1, state: "valid", account: { id: account, linkedMethods: ["password"] } }}
    billing={{ revision: 1, ledgerSequence: 1, currency: "microUSD", postedMicrousd: Number(paid), availableMicrousd: Number(paid),
      trialMicrousd: 0, paidMicrousd: Number(paid) }} />;
  return <main className="mx-auto max-w-3xl p-5"><button onClick={() => setAccount("account-b")}>Switch account</button>
    <CreditBillingPanel key={account} accountId={account} connected onSummary={updated} onRefreshBilling={refresh} cryptoContent={<p>Choose a cryptocurrency</p>} />
  </main>;
}
createRoot(document.getElementById("root")!).render(<Fixture />);
