import { describe, expect, it } from "vitest";
import { parseCertificate } from "./x509";
import { TEST_CERT } from "./x509.fixture";


describe("parseCertificate", () => {
  it("reads expiry, hosts, subject and issuer", () => {
    expect(parseCertificate(TEST_CERT)).toEqual({
      notAfter: new Date("2028-01-15T19:47:26Z"),
      dnsNames: ["api.acme.dev", "www.acme.dev"],
      commonName: "api.acme.dev",
      issuer: "Acme CA",
    });
  });

  it("returns null for anything that isn't a certificate", () => {
    expect(parseCertificate("hello")).toBeNull();
    expect(parseCertificate("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----")).toBeNull();
  });
});
