import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import {
  InteractionCard,
  buildElicitationContent,
  canSubmitElicitation,
  initialElicitationAnswers,
  parseElicitationFields,
} from "../src/renderer/src/components/InteractionCard";
import type { PendingInteraction } from "@axiom/axiom-acp-client";

test("approvals display concrete action details as text with only Allow and Deny buttons", () => {
  const interaction = { id: "permission", kind: "permission", payload: {
    toolCall: { title: "Approve command:\nrun echo <script> in /My Project" },
    options: [
      { optionId: "allow_once", name: "Allow once", kind: "allow_once" },
      { optionId: "allow_exact_session", name: "Allow this exact operation for this Astrea session", kind: "allow_always" },
      { optionId: "allow_prefix_session", name: "Allow MCP server sume (side-effecting tools) for this Astrea session", kind: "allow_always" },
      { optionId: "reject_once", name: "Deny", kind: "reject_once" },
    ],
  } } as PendingInteraction;
  const html = renderToStaticMarkup(createElement(InteractionCard, { interaction }));
  assert.match(html, /run echo &lt;script&gt; in \/My Project/);
  assert.equal(html.match(/<button\b/g)?.length, 2);
  assert.equal(html.match(/>Allow<\/button>/g)?.length, 1);
  assert.equal(html.match(/>Deny<\/button>/g)?.length, 1);
  assert.doesNotMatch(html, /Allow this exact|Allow MCP server|Allow once|<script>/);
});

test("ACP form elicitation renders single-select enum options and text inputs from requestedSchema", () => {
  const interaction = {
    id: "elicitation-1",
    requestId: 7,
    sessionId: "sess-1",
    kind: "elicitation",
    payload: {
      mode: "form",
      sessionId: "sess-1",
      message: "AstreaAI needs 2 answer(s) to continue",
      requestedSchema: {
        type: "object",
        title: "AstreaAI questions",
        properties: {
          theme: {
            type: "string",
            title: "Choose a theme",
            minLength: 1,
            enum: ["cherry", "plain"],
          },
          note: {
            type: "string",
            title: "Add a note",
            minLength: 1,
          },
        },
        required: ["theme", "note"],
      },
    },
  } as PendingInteraction;

  const html = renderToStaticMarkup(createElement(InteractionCard, { interaction }));
  assert.match(html, /AstreaAI needs your input/);
  assert.match(html, /AstreaAI needs 2 answer\(s\) to continue/);
  assert.match(html, /Choose a theme/);
  assert.match(html, /role="radiogroup"/);
  assert.match(html, /role="radio"[^>]*><span>cherry<\/span>/);
  assert.match(html, /role="radio"[^>]*><span>plain<\/span>/);
  assert.match(html, /Add a note/);
  assert.match(html, /<input\b/);
  assert.match(html, /<button[^>]*disabled=""[^>]*>Continue<\/button>/);
});

test("multi-select and titled options parse cleanly, preserve option order, and enforce item limits", () => {
  const payload = {
    mode: "form",
    sessionId: "sess-2",
    message: "AstreaAI needs 2 answer(s) to continue",
    requestedSchema: {
      type: "object",
      properties: {
        tags: {
          type: "array",
          title: "Pick up to two tags",
          minItems: 1,
          maxItems: 2,
          items: {
            type: "string",
            enum: ["alpha", "beta", "gamma"],
          },
        },
        priority: {
          type: "string",
          title: "Priority level",
          default: "p2",
          oneOf: [
            { const: "p1", title: "High priority", description: "Immediate follow-up" },
            { const: "p2", title: "Normal priority" },
          ],
        },
        extras: {
          type: "array",
          title: "Optional extras",
          items: {
            anyOf: [
              { const: "docs", title: "Include docs" },
              { const: "bench", title: "Run benchmark" },
            ],
          },
        },
      },
      required: ["tags", "priority"],
    },
  };

  const fields = parseElicitationFields(payload);
  assert.equal(fields.length, 3);
  assert.equal(fields[0]?.kind, "multi-select");
  assert.equal(fields[1]?.kind, "single-select");
  assert.equal(fields[2]?.kind, "multi-select");

  const initial = initialElicitationAnswers(fields);
  assert.deepEqual(initial, { priority: "p2" });
  assert.equal(canSubmitElicitation(fields, initial), false);
  assert.equal(canSubmitElicitation(fields, { ...initial, tags: [] }), false);
  assert.equal(canSubmitElicitation(fields, { ...initial, tags: ["alpha"] }), true);
  assert.equal(canSubmitElicitation(fields, { ...initial, tags: ["alpha", "beta", "gamma"] }), false);
  assert.deepEqual(
    buildElicitationContent(fields, { ...initial, tags: ["gamma", "alpha"], extras: ["bench"] }),
    { tags: ["alpha", "gamma"], priority: "p2", extras: ["bench"] },
  );

  const interaction = {
    id: "elicitation-2",
    requestId: 8,
    sessionId: "sess-2",
    kind: "elicitation",
    payload,
  } as PendingInteraction;
  const html = renderToStaticMarkup(createElement(InteractionCard, { interaction }));
  assert.match(html, /role="checkbox"/);
  assert.match(html, /alpha/);
  assert.match(html, /beta/);
  assert.match(html, /gamma/);
  assert.match(html, /\(up to 2\)/);
  assert.match(html, /High priority/);
  assert.match(html, /Immediate follow-up/);
  assert.match(html, /Include docs/);
  assert.match(html, /Run benchmark/);
  assert.match(html, /aria-checked="true"[^>]*><span>Normal priority<\/span>/);
});

test("plan_propose allows submitting required decision while omitting empty optional fields", () => {
  const payload = {
    mode: "form",
    sessionId: "sess-plan",
    message: "AstreaAI needs 3 answer(s) to continue",
    requestedSchema: {
      type: "object",
      title: "AstreaAI questions",
      properties: {
        decision: {
          type: "string",
          title: "Review this plan",
          minLength: 1,
          enum: ["approve", "request_revision", "abandon"],
        },
        line_range: {
          type: "string",
          title: "Revision line/range (N, N-M, or all)",
          minLength: 1,
        },
        comment: {
          type: "string",
          title: "Revision comment",
          minLength: 1,
        },
      },
      required: ["decision"],
    },
  };

  const fields = parseElicitationFields(payload);
  assert.equal(canSubmitElicitation(fields, {}), false);
  assert.equal(canSubmitElicitation(fields, { decision: "approve", line_range: "   ", comment: "" }), true);
  assert.deepEqual(
    buildElicitationContent(fields, { decision: "approve", line_range: "   ", comment: "" }),
    { decision: "approve" },
  );
  assert.deepEqual(
    buildElicitationContent(fields, { decision: "request_revision", line_range: "12-18", comment: "  Split helper  " }),
    { decision: "request_revision", line_range: "12-18", comment: "Split helper" },
  );
});

test("empty, malformed, or URL-mode elicitation keeps Continue disabled and shows notice", () => {
  for (const payload of [
    null,
    { mode: "form", sessionId: "s", message: "Empty request", requestedSchema: { type: "object", properties: {} } },
    { mode: "url", sessionId: "s", elicitationId: "e1", url: "https://example.com", message: "Open URL" },
  ]) {
    const fields = parseElicitationFields(payload);
    assert.equal(fields.length, 0);
    assert.equal(canSubmitElicitation(fields, {}), false);
    const html = renderToStaticMarkup(createElement(InteractionCard, {
      interaction: { id: "empty", requestId: 9, sessionId: "s", kind: "elicitation", payload },
    }));
    assert.match(html, /did not include any form fields/);
    assert.match(html, /<button[^>]*disabled=""[^>]*>Continue<\/button>/);
    assert.match(html, /<button[^>]*>Decline<\/button>/);
  }
});
