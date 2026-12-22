// @vitest-environment jsdom
import { describe, it, expect } from "vitest";
import { render, screen } from "@testing-library/react";
import { RepoBadge } from "./RepoBadge";

describe("RepoBadge", () => {
  it("labels the badge with the repo slug", () => {
    render(<RepoBadge slug="acme/storefront" />);
    expect(screen.getByLabelText("acme/storefront")).toBeInTheDocument();
  });

  it("renders an external link to the PR when href is given", () => {
    render(<RepoBadge slug="acme/storefront" href="https://github.com/acme/storefront/pull/42" />);
    const link = screen.getByRole("link", { name: "acme/storefront" });
    expect(link).toHaveAttribute("href", "https://github.com/acme/storefront/pull/42");
    expect(link).toHaveAttribute("target", "_blank");
  });

  it("is non-interactive (no link) when href is absent", () => {
    render(<RepoBadge slug="acme/storefront" />);
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
  });

  it("includes the PR number and state in the label and stamps the state", () => {
    render(
      <RepoBadge
        slug="acme/storefront"
        href="https://github.com/acme/storefront/pull/42"
        state="merged"
        prNumber={42}
      />,
    );
    const link = screen.getByRole("link", { name: "acme/storefront #42 · merged" });
    expect(link).toHaveAttribute("data-pr-state", "merged");
  });
});
