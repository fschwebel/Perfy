# Hardware report and support card review

Summary: the hardware report (`perfy report --hardware`, format 1) is meant to come with an issue from a PC that
Perfy supports only in part, but it cannot yet answer the questions that adding support raises. It holds no readings,
it does not say which sensor chip the board has, and its network part is redacted to nothing. Meanwhile the card's
"Save the report" writes the advice report, which names the PC's programs, for a public issue. Proposed: one copy of
the whole hardware report for the issue body, and additions in three cost tiers (HRS-1 to HRS-9).

Status: review note, 2026-11-24, on 0.2.1039 (ce974a9c). Decided the same day (DEC-248): HW-CARD (b) and
HW-CONTENT (c), built as items 428 to 431 of [PROGRESS.md](../../dev/PROGRESS.md); DEC-248 records where HRS-4,
HRS-5, HRS-7 and HRS-8 are placed, which section 4 follows.

## 1. Purpose and method

The report serves an issue about a component Perfy does not support, or supports only in part. A received report
also becomes a fixture and a replay trace ([compatibility.md](../compatibility.md) §5). Method:
- read the report of the development PC, written live on 0.2.1039 (205 lines, 10.7 KB);
- read its specifications: compatibility.md §5 (format 1) and [ui.md](../ui.md) §3.8.1 (the Hardware support card);
- read the code paths: `cli::hwreport`, `ui::report_save`, `ui::pages::support`, and `broker::pawnio_helper`
  (`detect_superio`);
- for each kind of support work, list what a maintainer needs and check whether the report gives it.

## 2. The card's buttons today

| Element | What it does (verified in the code) |
|---|---|
| "Copy these lines" (HR-2) | Copies the report's "Hardware support" section to the clipboard, about 13 lines on the development PC: a version line, the summary, one row per component and its limitation lines. |
| "Save the report" | Writes the **advice** report (`ui::report_save::save`, which calls `cli::report::render`) to Documents, not the hardware report. ui.md §3.8.1 says so ("until a decision on what it writes (D-HR2)"); the README says the button saves the hardware report, which is wrong. |
| Invitation | Asks the reader to open an issue, paste the copied lines and attach the saved report, and says that both hold no names beyond the redaction list. |
| `perfy report --hardware` | Reachable from a command line only. |

Findings:
- **F1 (privacy and the wrong document).** The advice report attributes workloads to programs and names them by
  executable name: games and tools, with their shares of GPU time and the hours of gaming. Its redaction does not cover program names, and the
  invitation's list does not mention them. A reader who follows the invitation therefore publishes their programs
  in a public issue, in a file that says nothing about the hardware a maintainer needs.
- **F2 (two steps where one is enough).** The copied lines are a subset of the hardware report. A GitHub issue body
  holds up to 65,536 characters; the report of the development PC is 10.7 KB, and the committed report goldens are
  about 5 KB each. The whole report fits in the issue body, where it can be searched without downloading an
  attachment. Pasting the rows and attaching a file asks two things of the reporter, and an issue that gets only the
  rows lacks the inventory and the sources.

The use case of "Copy these lines" was a summary in the issue body beside an attached full report. With the full
report pasted as the body, its summary comes first anyway, so the button is no longer needed.

## 3. What adding support needs, and what format 1 gives

| Work | What a maintainer needs | In format 1 | Gap |
|---|---|---|---|
| Board sensors on another board | The sensor chip and its ID; the chipset; the readings, to match inputs with HWiNFO's | Board maker and product; "Not supported (Perfy reads the NCT6687D of MSI boards only)" | The broker reads the chip ID register at 0x2E and 0x4E on every board and keeps it only for an NCT6687 (`detect_superio`); no readings |
| Intel CPU readings (unchecked until a tester's report, cpu-support.md §8.4) | Family, model, stepping, microcode; which IntelMSR series arrive; their values | All but the values (the Sources table names the metrics) | Readings |
| NVIDIA GPU (unchecked until a real card is read) | nvml.dll version; the series; their values | Version and series | Readings |
| Laptop battery (unchecked, DEC-151) | Battery facts (name, maker, design and full-charge capacity); charge, energy and rate values to compare with Windows' battery report | Neither: the `battery` family is left out as "not hardware" (D-HR1 list) | The `battery` family; readings |
| CCD temperatures on an unchecked CPU layout | Family, model, L3 per CCD; `cpu.temp.ccd` values | Facts yes | Readings |
| DIMM temperatures on Intel chipsets | The SMBus controller (PCI vendor and device ID) | Nothing about the chipset | Platform PCI IDs |
| Another AIO cooler | The USB device (vendor and product ID, product name) | Nothing | USB devices of cooler makers |
| Network features | The adapters (driver description, Ethernet or Wi-Fi, physical or virtual) | Only `<interface-alias>`, once per adapter: the Network row and the `net` family carry no information after redaction | Adapter descriptions |
| Windows build checks (PG-02, `OsBuildNotAllowed`) | Build, revision (UBR), edition | "10.0.<build>" only; `os` facts left out | `os` facts |
| Laptop sleep after resume | The sleep states (Modern Standby or S3) | `sleep` left out | `sleep` facts |
| Failing sources | Status, reason, detail; the versions of PawnIO and its modules, the Ryzen Master SDK and PresentMon | Status and detail of sources that are not ok; no versions (HR-7) | Versions |

Noise, in a report meant for hardware:
- the Sources table lists the workload classifier with 26 `label.*` metrics, and the collector's own `self.*`
  series;
- "Reads" (reads since the service started) has no unit or explanation in the table.

## 4. Proposals

| ID | Change | Where | Review |
|---|---|---|---|
| HRS-1 | The card: one "Copy the report" button that puts the whole hardware report on the clipboard for the issue body, and "Save the report" writes the hardware report too. The invitation becomes one step: open an issue, paste, read it before sending. If the report is longer than 60,000 characters, the copy says so and points to the saved file. A hardware-support issue form in the repository asks for the paste. The README and ui.md §3.8.1 follow. Settles D-HR2 (U23). | `perfy.exe` (UI), repository | none (UI only) |
| HRS-2 | A Readings section: for each hardware series (temperatures, voltages, fans, clocks, power, battery, Wi-Fi signal), the input label, the last value with its unit, and the minimum and maximum over the last 10 minutes (or since the service started). No per-process, frame or workload series. Read over the UI pipe with `QuerySeries`, as `perfy export` does. This makes the report the tester's report that the unchecked states wait for, and gives replay traces real values. | `perfy.exe` (CLI) | none (no service change) |
| HRS-3 | Scope fixes: add the `battery`, `os` (build, revision, edition) and `sleep` families; move the workload classifier and the collector's own series out of the Sources table into one line; explain "Reads". | `perfy.exe` (CLI) | none |
| HRS-4 | Physical network adapters by their driver description and kind (Ethernet, Wi-Fi), from `MIB_IF_ROW2` `HardwareInterface`; virtual adapters counted, not named, because their description can name the software they belong to; the aliases stay redacted. | collector inventory, `perfy-win` | diff review |
| HRS-5 | The sensor chip's ID at both configuration slots, also when it is not an NCT6687 ("0x2E: 0xD802, 0x4E: no answer"). The reads already happen; no new hardware access. Carried by a broker event in the Application log, which the report reads. | broker | diff review (privileged code) |
| HRS-6 | Platform PCI IDs: host bridge, LPC or ISA bridge and SMBus controller, as vendor:device and revision (SetupAPI, as a user). | collector inventory, `perfy-win` | diff review |
| HRS-7 | USB devices of cooler and lighting makers only, by a checked list of vendor IDs: vendor and product ID and product name, parsed from hardware IDs, never the instance ID or a serial number. | collector inventory (SetupAPI), `perfy-win` | diff review |
| HRS-8 | The versions of PawnIO and its modules, the Ryzen Master SDK and PresentMon (HR-7), read from their files as the signed-in user, as for the AMD runtimes. | `perfy.exe` (CLI) | none |
| HRS-9 | `cargo xtask scrub --report` accepts the new parts: readings carry no identifiers, while USB product names and adapter descriptions are checked like the other free text. | xtask | none |

None of these parts identifies a person. PCI and USB IDs, chip IDs and driver descriptions name hardware models.
Serial numbers stay out, as the redaction already ensures.

Cost tiers for HW-CONTENT:
- (a) `perfy.exe` only: HRS-2, HRS-3 and HRS-9. No privileged code changes.
- (b) (a), plus HRS-4, HRS-5 and HRS-6, the facts a board, chipset or network port needs. Each comes with a diff
  review before it ships.
- (c) (b), plus HRS-7 and HRS-8 (agent and protocol changes).

Recommended: HW-CARD (b) (HRS-1) first, because it removes F1. Then HW-CONTENT (b): the sensor chip ID and the
chipset are the first facts that adding a board or a DIMM sensor path needs, and the readings are what the unchecked
Intel, NVIDIA, battery and CCD-layout states are waiting for.
