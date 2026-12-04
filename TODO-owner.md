# TODO for the owner (things that need other parties or only you can do)

Written 2026-11-12. Untracked on purpose (like `backlog.md`); delete items as they are done.

## Consent from other parties (blocks bundling)

1. **FatturaPA schema — Agenzia delle Entrate / Sistema di Interscambio**
   - What: written consent to redistribute, unmodified, `Schema_VFPR12_v1.2.3.xsd` (FatturaPA, current version) inside an open-source desktop app (MIT OR Apache-2.0), with attribution.
   - Why: the "Copyright" page of fatturapa.gov.it reserves all rights and forbids copying or distributing without written consent of the Sistema di Interscambio. Your own approval cannot replace theirs.
   - Until then: FatturaPA invoices are recognised but get **no** schema validation; the tool says "not bundled (licence)".
   - Fallback that needs nobody's consent: let the user point XmlCraft at a copy they downloaded themselves (not built yet; say the word and it goes on the plan).

2. **Peppol BIS Billing 3 rules — OpenPeppol AISBL**
   - What: consent to redistribute the Peppol BIS Billing 3 Schematron rules (repo `OpenPEPPOL/peppol-bis-invoice-3`, version 3.0.22 at the time of writing) unmodified in the app.
   - Why: the repository has no licence file, and its "Statement of copyright" says the material may not be modified, redistributed, sold or repackaged without prior consent of OpenPeppol AISBL.
   - Until then: Peppol invoices are validated against EN 16931 only; the Peppol stage is reported as not run.
   - Same fallback as above (user-supplied files).

## Things only you can confirm or do

3. **Read the wording in `AGENTS.md` §1.6.** An agent added "approved by the owner 2026-11-11" for `EUPL-1.2` (CEN EN 16931 rules) and the UN/CEFACT terms (CII schemas). You approved widening the allowlist on 2026-11-12; please read the sentence once and change it if it says more or less than you mean.

4. **PdfCraft: upstream the `hayro-jbig2` patch** (or publish the patched crate). XmlCraft depends on `pdfcraft-cos` by git revision and has to repeat PdfCraft's `[patch]` for `hayro-jbig2`. If PdfCraft stops needing the patch, XmlCraft's manifest gets simpler. PdfCraft is your project; nothing blocks on it.

5. **Signing secrets for releases** (unchanged since 0.1.0): Windows builds are unsigned and macOS is only ad-hoc signed. Apple Developer ID and a Windows certificate (or Azure Trusted Signing) are accounts and money only you can set up; see `docs/releasing.md` "Signing".

6. **Conformance claims for e-invoices.** Before the README or release notes say "PDF/A-3" or "Factur-X conformant", the generated PDFs should pass **veraPDF** and **Mustang** (both free tools; you allowed using them as black-box oracles). If they fail on something that needs a decision (for example which ICC profile, or a different Factur-X version), it comes back to you.

## Not needed from you any more (approved 2026-11-12, recorded here so it is not asked again)

- Bundle a CC0 sRGB ICC profile (saucecontrol/Compact-ICC-Profiles) so generated PDFs can be PDF/A-3b.
- Template format additions (`top=`, `number` / `unit` filters, `{document_name}`).
- Saxon-HE, veraPDF and Mustang as local black-box test oracles (never read their source; never commit their outputs).
- Widening XmlCraft's own licence allowlist where the publisher's licence permits redistribution.

## Decision for you: chrono is declared unmaintained (RUSTSEC-2026-0543, 2026-11-18)
`cargo deny` started failing on all versions of chrono ("unmaintained"; no vulnerability). `deny.toml` now ignores it with a reason (PR "chore(deny)"), so CI is green again. CLAUDE.md requires all time handling to go through chrono, and PdfCraft's `pdfcraft-cos` depends on it too. Do you want a migration to `jiff` (or `time`) later? It touches every crate that formats or computes dates (XSD date/time types, the XBRL and e-invoice dates, file stamps) and would also need PdfCraft to move.
