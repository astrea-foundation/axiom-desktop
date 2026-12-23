import { useState } from "react";
import { createRoot } from "react-dom/client";
import type { ElicitationOutcome, PendingInteraction } from "@axiom/chat-core/viewTypes";
import { ChatHostProvider } from "@axiom/chat-ui/ChatHost";
import { InteractionCard } from "../../../src/renderer/src/components/InteractionCard";
import "../../../src/renderer/src/index.css";

type RecordedCall = { id: string; outcome: ElicitationOutcome };

function InteractionHarness() {
  const [interaction, setInteraction] = useState<PendingInteraction | null>(null);
  const [calls, setCalls] = useState<RecordedCall[]>([]);

  Object.assign(window, {
    __interactionTest: {
      setInteraction: (next: PendingInteraction | null) => {
        setInteraction(next);
      },
      reset: (next: PendingInteraction | null) => {
        setCalls([]);
        setInteraction(next);
      },
      calls: () => calls,
    },
  });

  return (
    <ChatHostProvider
      host={{
        resolveElicitation: async (id, outcome) => {
          setCalls((current) => [...current, { id, outcome }]);
        },
      }}
    >
      <main className="min-h-screen bg-[var(--color-bg-base)] p-6">
        <div className="max-w-lg">
          {interaction ? <InteractionCard key={interaction.id} interaction={interaction} /> : null}
        </div>
      </main>
    </ChatHostProvider>
  );
}

createRoot(document.getElementById("root")!).render(<InteractionHarness />);
