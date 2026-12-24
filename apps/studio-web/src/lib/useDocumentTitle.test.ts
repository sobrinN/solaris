import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  applyDocumentTitle,
  formatDocumentTitle,
  type DocumentTitleTarget,
} from "./useDocumentTitle.ts";

describe("useDocumentTitle - formatDocumentTitle", () => {
  it("prioritizes the sign-in title when authRequired is true", () => {
    assert.equal(
      formatDocumentTitle({
        authRequired: true,
        hasClient: true,
        hasActiveProject: true,
        activeProjectName: "Solaris Launch Cut",
      }),
      "Sign In — Solaris",
    );

    assert.equal(
      formatDocumentTitle({
        authRequired: true,
        hasClient: false,
        hasActiveProject: false,
      }),
      "Sign In — Solaris",
    );
  });

  it("returns the static fallback title while the engine client is bootstrapping", () => {
    assert.equal(
      formatDocumentTitle({
        authRequired: false,
        hasClient: false,
        hasActiveProject: false,
      }),
      "Solaris — Autonomous AI Video Editor",
    );
  });

  it("returns the PreEditorChat title when no project is active", () => {
    assert.equal(
      formatDocumentTitle({
        authRequired: false,
        hasClient: true,
        hasActiveProject: false,
      }),
      "New Project — Solaris",
    );
  });

  it("includes the project name first when a named project is active", () => {
    assert.equal(
      formatDocumentTitle({
        authRequired: false,
        hasClient: true,
        hasActiveProject: true,
        activeProjectName: "Solaris Launch Cut",
      }),
      "Solaris Launch Cut — Solaris Studio",
    );
  });

  it("updates cleanly when a project is renamed", () => {
    const initial = formatDocumentTitle({
      authRequired: false,
      hasClient: true,
      hasActiveProject: true,
      activeProjectName: "Draft Cut",
    });
    const renamed = formatDocumentTitle({
      authRequired: false,
      hasClient: true,
      hasActiveProject: true,
      activeProjectName: "Final Director Cut",
    });

    assert.equal(initial, "Draft Cut — Solaris Studio");
    assert.equal(renamed, "Final Director Cut — Solaris Studio");
  });

  it("falls back to Solaris Studio when the project name is blank or missing", () => {
    for (const activeProjectName of ["", "   ", "\n\t  ", undefined, null]) {
      assert.equal(
        formatDocumentTitle({
          authRequired: false,
          hasClient: true,
          hasActiveProject: true,
          activeProjectName,
        }),
        "Solaris Studio",
      );
    }
  });

  it("collapses internal newlines and extra whitespace in project names", () => {
    assert.equal(
      formatDocumentTitle({
        authRequired: false,
        hasClient: true,
        hasActiveProject: true,
        activeProjectName: "  Solaris\n  Launch\t\tCut  ",
      }),
      "Solaris Launch Cut — Solaris Studio",
    );
  });
});

describe("useDocumentTitle - applyDocumentTitle", () => {
  it("writes the formatted title to the provided document target", () => {
    const mockDoc: DocumentTitleTarget = {
      title: "Solaris — Autonomous AI Video Editor",
    };

    assert.equal(applyDocumentTitle("New Project — Solaris", mockDoc), true);
    assert.equal(mockDoc.title, "New Project — Solaris");

    assert.equal(
      applyDocumentTitle("Solaris Launch Cut — Solaris Studio", mockDoc),
      true,
    );
    assert.equal(mockDoc.title, "Solaris Launch Cut — Solaris Studio");
  });

  it("skips redundant assignments when document.title already matches", () => {
    let currentTitle = "New Project — Solaris";
    let writeCount = 0;
    const mockDoc: DocumentTitleTarget = {
      get title() {
        return currentTitle;
      },
      set title(next: string) {
        writeCount += 1;
        currentTitle = next;
      },
    };

    assert.equal(applyDocumentTitle("New Project — Solaris", mockDoc), true);
    assert.equal(writeCount, 0);

    assert.equal(applyDocumentTitle("Sign In — Solaris", mockDoc), true);
    assert.equal(writeCount, 1);
    assert.equal(currentTitle, "Sign In — Solaris");
  });

  it("safely no-ops when document is missing or null", () => {
    assert.equal(applyDocumentTitle("New Project — Solaris", null), false);
    assert.equal(applyDocumentTitle("New Project — Solaris"), false);
  });
});
