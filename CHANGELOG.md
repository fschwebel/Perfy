# Changelog

The main changes of Perfy per release, newest first, in plain words. A release is one version of the installer
package; the date is the day the package was built (UTC). The window shows this file under About.

## 0.4.24 - 2027-01-01

- If an upgrade fails, the version you had runs again within seconds, with all its settings and its recorded data.
  Before, its service stayed stopped and recorded nothing until an administrator repaired Perfy.
- Remove Perfy on the setup's own page works: before, it ended with an error, and only Uninstall in Windows' Settings
  removed Perfy. Repair is greyed out where Perfy's setup would refuse it.
- Minor security fix: somebody with an account on the PC but without administrator rights could remove parts of Perfy,
  or add its hardware sensors service, from a command line. They could not run a program of their own or read data that
  way. The setup now refuses it.
- Programs running with low integrity, such as a sandboxed browser process, can no longer open Perfy's connections to
  its service.
- BIOS advice knows the releases up to 1 January 2027 for HP and Lenovo systems and for ASUS, MSI, Colorful, Maxsun and
  Supermicro boards. On Dell systems Perfy no longer says that a BIOS is the newest one, because Dell's public catalog
  dates from June 2026.
- Advice asks for HP Support Assistant 9.55.10.0 or later, the version that fixes the security flaw HP published in
  September 2026. On Ryzen 9000 desktop processors, the BIOS advice checks for AMD's security fix AMD-SB-7055, and says
  how to check for the one of August 2026, which Perfy cannot see.
- The advice on AI models keeps its figures for the graphics card's memory bandwidth, and the advice on processors its
  list of models for current AMD desktop boards; earlier versions leave both out from 2 January 2027.
- About has a Third-party notices button: it shows every library, font and other work that Perfy contains, with its
  copyright and licence. The setup also installs this text as THIRD-PARTY-NOTICES.txt in C:\Program Files\Perfy.
- The setup's texts and Know your PC say what this version does: where the Change components button is, and which
  processor limits Perfy reads.

## 0.3.485 - 2026-12-29

- Time whose stored readings are damaged is shown as "Not read" on Bottlenecks and Measurements, with the cause, instead
  of as time without data; Advice, Compare and Explain name what they could not read and leave it out.
- One damaged value among the stored readings no longer stops the daily maintenance, or Perfy's service at its start.
  A daily check repairs a damaged index when it can prove which copy is right; what it leaves is named in its log.
- `perfy export` of a full day takes about 8 seconds instead of about 30, Bottlenecks over a month is read about 13
  times faster by the service, and the window's requests no longer get slower as the day goes on.
- Advice is worked out in less than half the time (on copies of 14 days of history: 2.5 to 1.4 s, then 1.0 to 0.7 s with
  a second change), and after the PC wakes it is brought up to date at once instead of up to 10 minutes later.
- The window uses less processor time: in measurements with simulated data, drawing Now takes 38 to 58 % less,
  Components 50 to 72 % less and Bottlenecks 60 % less.
- A gap in the history is divided by cause: only the time the PC slept reads as sleep, where one short sleep gave its
  name to hours without data. The last seconds of a live range read "Not stored yet" instead of "Not recorded".
- Explain names the sources that gave no reading at that second and has a key for the notation of its details;
  "Refresh" and a new connection ask again for the explanation, the score lanes and the whole-history overview.
- When the window cannot open or stops, a message box says why and what to do, where nothing appeared before: for
  missing graphics (OpenGL), how to get them, also in a virtual machine, and how to write a report meanwhile.
- Clearer texts: every list of shares adds up to 100 %, a "Not checked" row on Components says why, Now's Power tile
  says why there is no estimate, and a nearly flat line no longer has repeated axis marks.
- Storage: the history gains fields that earlier versions cannot open: if this upgrade is rolled back, or Windows
  returns to a restore point from before it, the earlier version records nothing (no data is lost) until this package
  is installed again.

## 0.3.135 - 2026-12-09

- After a boot, the hardware sensors service starts PawnIO and the Ryzen Master SDK once Windows has installed no
  driver for 10 seconds, so a vendor utility that installs its own driver at startup no longer makes Perfy turn PawnIO
  off as a precaution. Those sensors appear about 10 seconds later.
- `pawnio = "off"` and `rmsdk = "off"` in `C:\ProgramData\Perfy\config.toml` now turn those sensors off within two
  minutes, without a restart; before, these two settings were ignored. If you set one of them earlier, those sensors
  stop after this upgrade.
- The window's messages are in plain words: a source stopped as a precaution says what changed, that the hardware
  is fine, the command to paste in Terminal as administrator and when the sensors will be back; a source turned off in
  the settings file names the file, the line and how to open it.
- Texts that come straight from Perfy's services or from vendor software are labelled "Technical detail", and a
  missing Microsoft Visual C++ runtime is shown as a problem to fix, with the fix.
- The Ryzen Master SDK's readings no longer show "busy" each time another tool briefly holds the PCI bus: a sample
  read again 250 ms later is only late.

## 0.3.122 - 2026-12-06

- Now's Frames, Storage, Network and Power tiles scale to a top that means something, the display's highest refresh
  rate (at least 120 Hz) or the highest 1-minute average since the part last changed, written "max 500 W" in the
  tile's corner and explained when you point at the tile.
- Changes name each value of a device added or removed ("kind integrated; Resizable BAR off"), and a changed value
  uses the same names ("Memory JEDEC speed 4800 -> 6000 MT/s").
- With two monitors, the frame-rate states and the refresh rate advice use the monitor that shows the game, found
  again after docking or a change of the main display.
- The graphics card's details are kept when a driver update lists no graphics card for a moment, instead of being
  recorded as removed and added again.
- On a PC where PawnIO finds no sensor to read, the hardware sensors service says "not supported" instead of
  restarting its helper again and again, and it no longer waits for a sensor bus that has no device.
- The service bounds what one request can read (a Compare run of more than 31 days is refused), keeps its database
  log and buffers small, and stores a hardware fact that flips all day at most every 3 hours.
- Setup: Start empty on a first install, a removal that cannot delete the recorded data is refused instead of
  claiming it, the hardware sensors service's safety stops survive an uninstall, and About names a data folder that
  setup set aside.
- An upgrade no longer fails when the stored reader account cannot be looked up, and a standard user is no longer
  offered a Remove button that always refuses.

## 0.3.58 - 2026-12-06

- Now's tiles draw their 5-minute chart behind their texts across the whole tile, so the tile's height is the chart's
  scale (a load's 100 % is the top of the tile), and the tiles take less room.
- Clearer wordings across the window: "Not limited (idle)" in the legends, "No workload", frame caps in frames per
  second, "All 6 components of this PC are supported", Compare's 95 % confidence intervals, and more.
- Advice gives an NVMe drive's own throttling time, read from its thermal-management counters, instead of the length
  of the disk activity around it: a few seconds of throttling during a long install are no longer advice.
- Advice's graphics card cooling item gives the time at the card's limit as a share of the workloads' time, and a
  stress test on a PC that does not read the CPU temperature no longer counts as lost all-core clock speed.
- Bottlenecks' visible period lists every limiter's share, a session's line counts the limiters it does not name,
  and Measurements marks a mean as approximate on long ranges too.
- A session without the Perfy agent is described the same way everywhere, and Explain names AMD's graphics library
  as missing only on a PC with an AMD graphics card.
- The installed service reads the hardware inventory again after waking from sleep, records a clock change once, and
  keeps its memory readings on a PC without a page file.
- The hardware sensors service keeps reading the other sensor buses when one fails at its start or after waking, and
  writes an event that names a bus it stops reading.
- With two monitors, the refresh rate advice uses the monitor that shows the game, not the main one.

## 0.3.35 - 2026-12-06

- The optional component that reads the board and CPU sensors is called the hardware sensors service everywhere: on
  Now, in the sources' reasons, in Know your PC, in the hardware report and in Windows' Services list.
- `perfy report --hardware` and "Save the report" write the hardware report also when the service cannot be reached,
  each part that needs the service saying so, with the runtimes, files and Windows version read as always.
- Measurements' "Is it running hot?" charts an Intel PC's temperatures, the board's and the coolant's, and "Is the CPU
  held back by its limits?" charts an Intel PC's package power with its long- and short-term power limits.
- Components names the common chassis types (tower desktop, mini-tower, portable) instead of their codes, and Advice
  counts a portable, hand-held or sub-notebook chassis as a laptop.
- One drive whose BitLocker state cannot be read no longer hides the state of the others: it reads "not known".
- The frames of a game's last second, handed over after its capture stopped, are counted in the rejected rows instead
  of being dropped without a trace.

## 0.3.27 - 2026-12-06

- A monitor that goes to sleep no longer adds a "Display ... removed" and "added" pair to Sessions & events and to
  Compare's change list: the display's facts are kept while every monitor is off.
- Compare leaves out a session that spans both of its windows (a game around a change, for example) and says so,
  instead of counting it on both sides with the same numbers.
- On an Intel PC with a memory kit whose only profile is AMD's EXPO, Memory profile sets the kit's speed by hand
  instead of asking for a profile that most Intel boards do not offer.
- When one hardware sensor bus fails every reading (the motherboard's Super I/O after a driver change, for example),
  the hardware sensors service stops reading it until the next restart or wake and keeps reading the others, instead
  of switching between Unavailable and Running every second.

## 0.3.22 - 2026-12-06

- Sessions & events no longer lists a false "Clock step: a sample time went back by ... h" after waking from sleep,
  and the return of a display after a monitor standby is recorded, not only its removal.
- On a PC with a laptop's power adapter, the power tile names the rest of the PC idle or under load from the laptop's
  own figures, and Advice counts the time on battery and on AC power in full (it counted a fifth of it).
- The Perfy agent withdraws its graphics cards' readings when a driver update stops its library, instead of leaving
  them shown as stale.
- "Save the report" writes into your Documents folder also when OneDrive has moved it, and `perfy export` deletes
  its partial file when it fails.
- Clearer words: counts of one ("1 day", not "1 days"), Compare's "Frame rate, median" and "1 % low", and the same
  workload names in the Explain panel as everywhere else.
- Ages of a minute or more read in minutes and seconds, times on ranges of several days carry their date, and About
  says the history size is not known instead of showing the default while the service has not said it.
- The check of the machine's program folders (PATH) keeps a Microsoft Entra ID account's identifier out of the stored
  facts, and the guard against network paths refuses more disguised forms.

## 0.2.1074 - 2026-11-25

- Now and Measurements: on a processor with two kinds of cores (performance and efficient cores, or full and compact
  cores), the names of the core groups on the CPU heat strip no longer cover each other; a name too long for its
  place is shortened and shows whole on hover.
- Bottlenecks: each row of the Explain panel ends inside the panel. Measurements: a long "Not available" message on
  the overview and a long core name on a per-core chart are shortened instead of running past their area.

## 0.2.1070 - 2026-11-25

- The hardware report adds the sensors' readings of the last 10 minutes, the versions of PawnIO, the Ryzen Master SDK
  and PresentMon, the network adapters by name, the chipset, the USB controllers of cooler makers and the board's
  sensor chip, never a program name or a time of your activity.
- Components: "Open the issue form" opens the Hardware support issue form in your browser (Perfy itself still makes no
  connection); the form says why reports matter and asks only for the report.
- GPU load: programs sharing one GPU engine no longer read above 100 %, and a reading Perfy cannot trust says
  "implausible reading" in every place instead of a dash or a cut-off value.
- GPU memory users are named by program instead of process ID, with a note when the programs listed hold less than
  half of the VRAM in use, for example during a WSL or virtual machine workload.
- Advice: the X3D check says which level 3 cache sizes Windows reported when they show no V-Cache, and the BIOS step
  names the board maker's support page (ASUS, MSI, Gigabyte, ASRock).
- The advice report lists only the inputs that apply to your PC, and the reports say "not used" for the vendor
  libraries of a GPU maker your PC does not have.

## 0.2.1053 - 2026-11-24

- Hardware support on Components: "Copy the report" and "Save the report" give the hardware report, never the advice
  report, which names your programs; the whole report fits in an issue, and the project's "Hardware support" issue
  form asks for it.
- The advice report and `perfy report` now say that they keep program names, so read the report before you share it.
- Advice no longer says "All good" from too little data: the Wi-Fi link, the SSD fill level, drive health, the hybrid
  processor setup and the stability watch wait until Perfy has observed enough, and name the time they observed.
- The hardware inventory names the network adapters by their driver's name (virtual adapters are counted, not named),
  the chipset's PCI devices and the USB controllers of cooler and lighting makers, never a serial number; plugging a
  device in is not recorded as a change.
- The hardware sensors service logs which sensor chip answers on boards Perfy does not read yet, for hardware support
  requests.
- The BIOS check sends a Dell, HP or Lenovo PC that the facts file does not list to its maker's update tools and
  support page.
- Building from source: a package built from a shallow clone is refused instead of getting an earlier release's
  version number.

## 0.2.1039 - 2026-11-23

- Advice: eight new checks: crashes and restarts from the Windows System log, drive health, free space for Windows
  updates, power settings, wired network speed, GPU cooling, the graphics card's PCIe link, and the power and
  temperature limits of NVIDIA cards.
- Advice: the stability watch, which warns when a PC logs memory or hardware errors after a memory profile is turned
  on, now works: Perfy reads those events from the System log, which Components lists as a source.
- Advice: the advised page-file size now clears the commit warning once it is set; when no size up to the RAM can,
  Perfy says so instead of giving one.
- Advice: steps and figures that were wrong in some cases are fixed or removed, such as a graphics card purchase on a
  laptop or a RAM kit size; each gain figure says whether it is a maximum, an estimate or measured on this PC.
- Advice and Bottlenecks: the refresh rate is the one Windows runs on the display that shows the game, not the
  monitor's preferred mode, which could say 60 Hz on a 144 Hz monitor; frame caps use it, and Measurements shows it in
  Hz.
- Bottlenecks: video encoding and copy work no longer count as graphics load, so recording or streaming does not read
  as a graphics card limit; in VR, a tie between the graphics card and one CPU thread goes to the graphics card.
  Stored history is relabelled once.
- Advice: every item's text was reviewed for clarity and accuracy; Re-Size BAR stays on for Intel Arc cards, the
  memory profile step states the SoC voltage limit after a SoC voltage alert, and memory profiles carry AMD's or
  Intel's warranty sentence.
- Advice: an item about a graphics card or a drive names it, a declined item comes back when it is about another card
  or drive, and the X3D setup check reads whether the Xbox Game Bar is installed; Bottlenecks and Compare word
  annotations and runs as Advice does.
- Perfy's programs no longer show a Windows error dialog when a library fails to load; the error is reported as a
  source that is not available.
- Storage: the stored history gains a table for System-log events, which earlier versions cannot open: if this upgrade
  is rolled back, or Windows returns to a restore point from before it, the earlier version records nothing (no data
  is lost) until this package is installed again.

## 0.2.978 - 2026-11-21

- Advice: the Commit pressure advice is written in plain words: it says what the commit charge and its limit are
  and what happens at the limit, gives the Windows page-file dialog's path and the numbers to type, and names the
  RAM once.
- Advice: an SSD's fill level is the median of its readings of the last 15 minutes, so one odd reading does not
  decide, and the advice says when it was read.
- Advice: long episodes are given in minutes instead of seconds, and an empty workload report names its dates.

## 0.2.970 - 2026-11-20

- Advice: an SSD's fill level is judged by its latest reading of the last 24 hours, not by the day's highest: a
  drive that has been emptied since is no longer advised as full, and the advice names the level the drive is at
  now.
- Now: a reading that an older version recorded and the service no longer collects (the Wear row of a hard disk)
  no longer shows as waiting for its first reading during the first 25 minutes after the window opens.

## 0.2.963 - 2026-11-20

- Bottlenecks: a game or a local AI model that already kept part of its graphics memory in system memory when Perfy
  started is judged once that memory stays lower for 30 seconds, instead of being taken as normal for as long as it
  runs. Stored history is relabelled once.
- Advice: an SSD that has been nearly full since Perfy was installed is advised with low confidence (no slowdown
  could be measured), and emptier days recorded after the full ones are compared too.
- Advice: low-confidence advice comes after the other advice of the same cost; the hybrid-processor check names the
  days with recorded use when they are fewer than its 30 days.
- Now: a value that is not current shows its age and is greyed out on the tiles and on Components, as on the cards,
  and its cell keeps room for the age.
- Now: the highest effective clock and Busiest CPU are greyed out only when their own reading is estimated; the
  clock's hover text names the estimated cores.
- Now: a drive card's state and the lines under its tables stay inside the card.

## 0.2.938 - 2026-11-19

- Frame timing: Perfy now bundles PresentMon 2.6.0 (2.5.1 before); its frame-time and dropped-frame values can
  differ slightly from earlier recordings of the same game.
- The history store uses SQLite 3.54.1 (3.53.2 before); stored data and settings are kept as they are.
- The window uses egui 0.37: check boxes are drawn as rounded squares; every page keeps its layout and its texts.
- Built with Rust 1.100, MSVC 14.52 and WiX 7.0.1, with the other third-party components updated to their newest
  reviewed releases.

## 0.2.924 - 2026-11-18

- Graphics: each GPU source (AMD ADLX, AMD ADL, NVIDIA NVML) shows its own state and reason on Now, About,
  Components and Support, in the Know your PC lessons and in the reports; a source switched off reads Off.
- Graphics: the status texts say what happens next, for example that Perfy retries a GPU that stopped responding,
  and a driver that does not date its samples reads Ok with a note.
- Sensors written every 2 s, and a fan reading waiting for confirmation, no longer show as Old.
- An estimated value says what it is estimated from.

## 0.2.907 - 2026-11-18

- Bottlenecks: the lanes and the verdicts now line up with the curves of Measurements; a score is smoothed over the
  two seconds before and after its second instead of the five before. Stored history is relabelled once.
- Bottlenecks: a resource is the limiter only while its score is at 0.4 or more, so no limiter shows an empty bar.
- Explain: a single graphics card reads "GPU" and "VRAM"; only the rows that count carry a word (limiter, on), and
  "not saturated" is the one name of that state, in the fold, the legend and the hover texts.
- No identifier of the machine appears in the window any more: network adapters are named by their alias or
  "Network adapter 1, 2...", and two drives of one model "#1" and "#2", the same on every page.
- Drives whose model name holds a double space are classified by their medium again, so a flash drive is no longer
  judged as a hard disk. Compare no longer fails on a damaged inventory.
- Ryzen Master: a record that reads 0 in a field the processor normally reports, or a limit below 0, is refused; a
  helper put on hold is tried again once a day; the one-time repair of stored records runs again under these rules.
- Board sensors: inputs with nothing connected and empty fan headers no longer store zeros, a fan reading that
  jumps for one cycle is confirmed before it is kept, and the board layout is chosen from the board's model.
- Graphics and drives: a GPU reading that stops changing is marked stale, and NVMe health logs that read all zeros
  or whose hours go backwards are refused.

## 0.2.850 - 2026-11-17

- Measurements and Bottlenecks share one range, Follow live and selected second: switching pages keeps the time
  you are looking at. Bottlenecks' range row has All and starts at 15 minutes.
- Measurements: what limited the PC (the Workload, Limited by and Not recorded lanes) is an item of the chart list,
  first on the Overview; "What limited my machine?" shows it above the processor, graphics, memory and disk charts.
- Measurements: every chart lines up on one time axis, also while scrolling. Estimated wall power is a chart you add
  from the picker (Power and battery), with its energy per day.
- Measurements: one status line replaces the block of text above the charts, and "Whole history" in the range row
  opens an overview of all the stored history, where a brush picks the range.
- Measurements: a chart's band breaks at gaps like its line; saturation scores read from 0 to 1; long ranges are
  labelled by months and years; voltages show three decimals; the picker leaves out board inputs with nothing
  connected.
- Bottlenecks: Explain folds the resources that are not saturated under "Not saturated (n)", closed by default, and
  names every device as the Limited by lane does.
- Ryzen Master: records the SDK leaves empty (zeros, impossible limits) are refused, and a one-time repair removes
  those stored before, so the processor temperature no longer shows a minimum of 0 degrees at 7 and 30 days.
- Advice is no longer computed in the background while no window is open; a window opened after a pause shows
  "Advice is being prepared" for a few seconds.
- After a display driver reset or a GPU that stops answering, GPU temperatures and values come back by themselves
  within 10 to 60 s, without a restart or a false "GPU removed". A disk that stops answering is an error for that
  disk only, and on a full or failing data volume recording resumes by itself.
- Lower background cost: the service wakes for work instead of on timers and reuses its buffers (measured without a
  window: 22 % less processor time), Bottlenecks draws a frame in about half the time, and the columns of Now's
  process tables no longer move as rows change.

## 0.2.635 - 2026-11-15

- Components is now the one page about your hardware: one row per component with its device, key values and how
  fully Perfy reads it; a row opens to its details, live values and sources. Sensors & coverage is gone.
- About, a new entry below Settings, holds Perfy's version and changelog, its own health and cost, the agent, every
  source with its status, the connection and the installation. Settings keeps your choices.
- Bottlenecks: Explain leads with the verdict and shows each resource's saturation as a bar, highest first, with its
  role (limiter, on, not counted); one line says why when the bars alone do not.
- Bottlenecks: with Details on, a lane per resource shows its saturation score over the range.
- Measurements: a chart with two units names the unit and line style above each axis, and a chart that takes another
  chart's place fits its own values again.
- Measurements: the series picker closes with its X and finds series through synonyms such as processor, graphics,
  storage or bottleneck.
- Now: the Frames tile keeps its 15-minute graph after a capture ends, for example when you switch to Perfy.
- Advice: the commit and memory items count all your use and give its split by workload; games are named from the
  game itself, not from the busiest program, and laptops get laptop steps whatever their processor.
- Advice: compile advice follows what held the single thread (a timing report, lighter debug information, splitting
  a crate), and drives no longer connected are left out of the SSD fill check.
- Versions now count the month's commits: this release is the 635th commit of November.

## 0.2.5 - 2026-11-15

- Advice: the page is one list ranked by what to do first. Each row opens in place; chips filter by section;
  early signals, information, passing checks and declined items sit in groups below, and checks that do not
  apply to this PC are hidden.
- Advice: "Decline" puts an item away; it comes back when its device changes or the finding gets worse, and
  "Undo" in the Declined group restores it at once.
- Advice: each finding names its likely cause: the programs that used the resource most, with their shares, the
  activity at the time, and the largest episodes with their dates and durations.
- Advice: an item is advised only when the problem comes back, on 3 days with a stated minimum each or in one
  long episode, and names its thresholds. A first or short occurrence is an early signal, shown as information.
- Advice: what the hardware does by design is information, not advice. A gain is stated only as a bound Perfy
  can measure, else "Perfy cannot estimate the gain"; a cooler purchase needs a bound of 10 % or more.
- Memory: a page file that Windows grows by itself is information, not advice to enlarge it.
- Advice reads the setup before advising: laptop steps on laptops, the boot mode before Re-Size BAR, folder
  permissions fixed with icacls, WSL told apart from other virtual machines, Dev Drive before scan exclusions,
  each disk on its own, and the display's variable refresh range.
- Advice: hardware specifications no longer expire, and a BIOS newer than Perfy's list is reported as "Perfy
  cannot say whether a newer one exists". The SoC voltage alert needs a sustained excess above 1.30 V.
- Window: a minimized window no longer piles up live data to apply when it is restored, and live data is drawn
  in one pass. Each query to the service opens the store faster.

## 0.2.4 - 2026-11-13

- Sensors: Perfy reads the thermal zones Windows reports on many laptops. While no CPU temperature is read, they
  show under their own names on Now's Board card and in a "Thermal zones" chart under Measurements.
- Sensors: a thermal zone is never shown as the CPU temperature, as the firmware decides what it measures. The
  chart picker always lists the zones.

## 0.2.3 - 2026-11-12

- Setup: when Windows cannot confirm that Perfy's programs closed during an upgrade, its message now says in plain
  words what OK and Cancel do.
- Measurements: a live chart keeps the same values for the same moment as time moves on; before, each refresh
  regrouped the samples and old peaks and ranges shifted. The navigator and long Timelines keep theirs too.
- Measurements: the CPU heat strip no longer shows dark vertical stripes between samples.
- Measurements: "Range across logical processors" shows its value at the cursor, then its range over the chart.

## 0.2.2 - 2026-11-12

- Setup says Upgrade on an upgrade: its button reads Upgrade, and the page says that the components checked there
  are kept.
- History: the default choice is named "1 year + summaries forever", which says what it keeps.

## 0.2.1 - 2026-11-12

- Versions are now numbered by month and release: 0.2.1 is the first release of November 2026.
- Displays: the list shows the screens connected now, primary first, with how each is connected; a laptop's own
  panel is named "built-in", and a monitor Windows only remembers, such as one from setup, no longer counts.
- Batteries: a battery whose driver refuses part of its details is still shown and recorded, losing only what was
  refused; the page says whether the values come from the driver or from Windows' power status, and a PC on a UPS
  is no longer taken for a laptop.
- Disk and power-meter queries ask the driver with the exact sizes Microsoft documents, as the battery query
  already did.
- The WSL configuration line says whether you have a .wslconfig file: Perfy's agent reads it for the signed-in
  user and keeps only a fingerprint, so the WSL memory advice knows whether to create or edit it.
- BIOS update advice knows 323 more Lenovo models, released from 2017 on, among them 2018 ThinkPad laptops.

## 0.1.1007 - 2026-11-11

- Setup installs by double-click, first install included, and its pages show every text in full at any display
  scale. The AMD sensor note appears only on AMD processors and the hardware sensors service is optional
  everywhere. Modify, Repair and Remove work from Settings > Apps.
- An upgrade closes Perfy's window and agent, so no old agent keeps running, also on a PC with the hardware sensors
  service, where setup no longer says that a restart is required; "Start Perfy agent" takes over from a
  left-over agent and says why a start failed.
- Perfy runs on every processor that runs Windows 11, including Celeron, Pentium Silver and Pentium Gold models
  that previously stopped it at start.
- Laptops: a battery read that failed is corrected, Wi-Fi signal is recorded even when Wi-Fi starts after Perfy, Intel
  memory power is recorded, 29 Intel laptop processors and more memory modules are known, and advice for a laptop
  no longer suggests desktop BIOS limits, coolers or sensor services.
- The Power estimate shows without a chosen power supply: it assumes a 750 W 80 PLUS Gold supply, or a laptop's
  adapter, until you choose yours in Settings.
- Wired VR headsets count as VR (SteamVR headsets, Rift, Varjo, Pimax Play), as does VR streamed through SteamVR or
  Virtual Desktop. More local AI tools are recognised. Stored seconds are classified again after the upgrade.
- History: six choices named by what they keep, "2 years" becoming Summaries forever. A shortening that deletes
  data asks first and waits 12 hours; one that deletes nothing applies at once.
- More models of the supported AIO cooler are looked for, a cooler that sends nothing unasked shows as waiting,
  and MSI 800-series boards get a checked input layout.
- The Storage tile shows an SSD's rate and latency; Compare, the Timeline, Advice and the report name workloads as
  the window does, and Compare hides minor churn behind "Show minor changes".
- The integrated-graphics advice says how to get a picture back if the screen stays black, exports name network
  adapters by position, and the audited AMD driver build is updated.

## 0.1.900 - 2026-11-07

- The SoC voltage advice ignores the hours in which the Ryzen Master readings were impossible (0 V, spikes),
  so a blocked SDK no longer raises a false Alert; the SoC voltage's plausible range is 0.5 to 2.0 V.

## 0.1.899 - 2026-11-07

- After an upgrade, opening Perfy starts the Perfy agent by itself: no more click on Start Perfy agent, unless the
  agent is turned off in Windows' Startup apps.
- The Processes card on Now ends with an Open Task Manager button, for every process and its details.

## 0.1.897 - 2026-11-07

- Now's cards stand in two columns at most: a wide window gives wider cards instead of a third column.

## 0.1.885 - 2026-11-06

- Now's cards stand in columns set by the window width alone: one below a window of about 1 530 points, two from
  there and three from about 2 150. Resizing the window no longer makes the columns jump, and every card keeps its
  full form.
- The upgrade check no longer fails an installation when the Ryzen Master readings are blocked by another program
  (AMD Software); the result records it instead.

## 0.1.878 - 2026-11-06

- Now is easier to take in at a glance: the time, workload, limiter and session in one line under the title, and
  larger tiles with the number in large type and the 5-minute chart as a line under the text.
- Now's detail cards stack in columns without gaps, and each 15-minute range is one "minimum - maximum" column.
- A helper that keeps failing is restarted every 10 minutes instead of every minute, and its line says it keeps
  failing rather than crashing.
- Ryzen Master readings that the SDK reports with impossible limits (for example a power limit under 1 W) are
  refused instead of being shown and stored.
- When the Ryzen Master readings fail, Sensors & coverage names the likely cause: AMD Software's own CPU metrics
  (CPUMetricsServer.exe), which use the same SDK.

## 0.1.859 - 2026-11-05

- A new look: the Inter font with clear text sizes, cards, icons beside each page in the side bar, and an accent
  colour that follows the one chosen in Windows Settings (Settings, Appearance, "Accent colour" switches to Perfy's
  own). In a narrow window the side bar shows its icons only.
- Know your PC is easier to read: topics as cards per subject with a short summary, lessons in larger text with
  this PC's own values in bold and gathered under "On your PC", and Previous and Next to go through the topics.
- Status lines with a coloured dot wrap under their text instead of under the dot, and the processor card shows
  power and current limits above 100 W or 100 A in full.
- Settings, About names the Inter font and the Lucide icons with their licences ("Font licences").
- A safety stop of PawnIO whose mark the service could not write now says so, instead of showing a command that
  would find nothing.
- A graphics card or adapter that was removed is named by its model, not by its PCI id.
- Advice ranks an item by its place among the items shown.
- The safety guard of the Ryzen Master and PawnIO readings no longer turns them off for a change that other software
  makes on its own at the same moment (Windows at startup, WSL, another vendor's updater); a new driver still does.
- Perfy's entries in the Windows Event Viewer show their text instead of "The description for Event ID ... cannot be
  found".

## 0.1.836 - 2026-11-04

- Now takes its second and third columns back by itself when a wide card narrows again, without resizing the window;
  the wide forms of its tables and the table beside the Measurements charts do the same.
- Unplugged drives, adapters and GPUs share one calm line per card, "Not connected: ...", with each device's detail
  on hover, instead of one line each ("no activity data") or blocks of stale rows that a drive read only a few
  seconds could keep for hours.

## 0.1.818 - 2026-11-04

- New workload "Rendering": Perfy recognises 3D renderers, video editors and encoders by what they use (processor,
  graphics card or video encoder), shows them on every page and gives render advice; `perfy run --workload render`
  marks a render you start.
- Perfy recognises 86 more build tools, and after the upgrade it relabels the stored history once in the background;
  the own-cost card shows how far that relabel is, the time left, and that it pauses while a game runs.
- A second whose data is missing stays unlabelled instead of being counted as idle, and a short stall no longer cuts a
  build or a render in two.
- Components has a Battery card on laptops; the sources summary counts a desktop's missing battery, Wi-Fi or SATA
  drives apart ("3 have no device here") instead of as problems.
- Hard disks no longer show an amber "Wear - no value" line: each drive gets only the values it reports.
- Clearer advice: the memory profile is named XMP, DOCP or EXPO for this PC, the WSL memory advice no longer assumes
  a .wslconfig file, and a tool or file Perfy could not check is said so instead of being reported as a finding.
- The window fits a 640 pt wide window, says "Not limited" everywhere, groups one second's changes per device, shows
  times with Windows' own time zone rules, and a wide cursor label no longer breaks Measurements.
- Upgrades: an upgrade with PawnIO already switched off no longer fails, and the broker writes its safety stop again
  when it could not record it; the admin steps refuse to run while such a stop is not recorded.

## 0.1.798 - 2026-11-03

- New page "Know your PC": 43 short lessons on how the parts of this PC work, chosen from its own hardware and
  quoting its own values; Advice items and Hardware support rows open the lesson behind them with "Why?".
- A sensor source that Perfy switched off after a safety check now shows as one calm "Off" notice with the command that
  turns it back on, instead of an error on every reading; the Hardware support card no longer calls it partial.
- PawnIO is no longer switched off when Windows changes the type of a per-user service such as WSL's file sharing.
- The frame rate no longer drops to 0 fps for one second when the capture delivers frames in bursts.
- An empty PawnIO reading no longer erases the processor temperature of the Ryzen Master SDK; after the upgrade Perfy
  relabels the stored history once in the background.
- Laptops: Perfy records the power source, the battery's capacity, wear and charge, Energy saver, the effective power
  mode, the chassis, the lid and Modern Standby, and shows the battery on the Hardware support card and in
  Measurements.
- Drives: each drive's bus is recorded and shown, a drive with no health source is named on the Hardware support card,
  and the wear of SATA SSDs is read from their statistics.
- The cooling advice counts the hours not checked for stress tools exactly and never writes "0 hours"; Diagnostics
  answers at once while Perfy counts the stored samples in the background.
- AMD processors with two core types are labelled "Core group" instead of P-cores and E-cores; with Windows in
  Chinese, Japanese or Korean the window draws that script with a Windows font; it shows the version of nvml.dll.
- Safer and clearer: the admin steps stop on any failed write, the staging checks run on the exact bytes staged,
  redacted reports also hide names next to an underscore, and the README and install guide are rewritten in plain
  words.

## 0.1.760 - 2026-11-01

- Perfy is now free software under the GNU General Public License, version 3 or later; Settings, About shows the
  licence and the legal notices.
- The graphics card's power and hotspot limit marks now reach the live labels, and after the upgrade Perfy relabels
  the stored history once in the background (some processor use for a while).
- Perfy's own processor use is right after the PC wakes from sleep (it read up to 140 times too high), and the health
  card counts awake time only.
- Compare compares the workload of the sessions it compares: one game session against one build is no longer called
  comparable.
- Advice matches devices by what they are, not by their position, so turning off the integrated graphics no longer
  raises "Resizable BAR is off again"; every concluded check says how sure Perfy is, and no purchase is advised from
  time that could not be checked for stress tests.
- Advice explains a graphics card held at its power limit in games and VR, names the upscaler of the card's maker, and
  the local-AI memory history names the program that runs the model, with its own memory.
- New "perfy report --hardware" writes a redacted hardware report for a support request, and the Hardware support card
  copies its lines with one button.
- Window fixes: the chart cursor reads the nearest sample, also of slow sensors; exports keep every tag of a second
  written by a service of this version; counts, tables and the CPU heat strip fit narrow windows and large text sizes;
  a renamed graphics card stays one device in the change lists.
- Better support for more PCs: processors with several processor groups or memory nodes, two graphics cards, AMD
  processors with two kinds of cores, Intel processors on Now, Timeline and the charts, and NPUs no longer counted as
  graphics cards.
- Safer: the window starts the agent and Explorer without passing its own handles, the board-sensor helper loads only
  the modules the processor needs, and release builds carry no build-machine paths.

## 0.1.448 - 2026-10-19

- A graphics card running at its power limit is now marked "power" on the Timeline and in Explain, and one at its
  hotspot temperature limit "thermal"; these marks could not appear before.
- On AMD cards Perfy reads the power limit set in AMD Software, read only; for the RX 9070 family it falls back to
  the standard values of the RX 9070 family.
- A local AI model that runs entirely on the graphics card is no longer labelled idle.
- An AI model split between the processor and the graphics card is no longer reported as running out of graphics
  memory.
- Advice words limits more carefully: a higher short-term Intel limit is described within its time window, Intel
  power ceilings stop at Intel's figure for the model, and Perfy says when it could not check a temperature.
- Disk fill-level advice keeps the other drives' history when one drive cannot be read.
- Smaller fixes: the wall-power lines add up to the headline, a disk lane on Bottlenecks is named by its drive
  letters, the Support card names the connected network adapters, and the chart cursor stays when the pointer
  leaves.

## 0.1.392 - 2026-10-17

- The wall-power estimate works again on a PC whose integrated graphics are switched off: it no longer waits
  for a reading from a graphics card that is not there.
- Board sensors through PawnIO (motherboard temperatures and fans) no longer switch themselves off when
  another program, such as a peripheral vendor's utility, starts or removes one of its own services while Perfy starts.
- If the board sensors were already switched off that way, they stay off until an administrator switches them
  back on; this release brings the step that does that and checks they run again.

## 0.1.382 - 2026-10-16

- On Bottlenecks, the 5 min and 30 min strips now apply to the Workload and Not recorded lanes too, not only Limited
  by, with each bin's shares in the hover. The Details button is now clearly highlighted when on.
- Compare's result table now fits the window at any size: a long text wraps in its column instead of pushing the
  second column off the right edge.
- A drive whose health Perfy reads every 10 minutes no longer looks broken in a window opened in between: its rows
  say when the reading is due, and warn only when one is really missing.
- The statistics over the last 15 minutes say "Since 08:05:12" while a freshly opened window holds less than that,
  so a minimum, maximum or mean never claims minutes it does not have.
- While Perfy updates older data to the current rules after an upgrade, Advice says so at the top, with how far it
  is; the advice may change when it ends.
- Perfy measures per-process values again on the newest Windows 11 builds (build 26300): it checks each new build
  before trusting it, and pauses those measurements until it has.
- A rare case is fixed where the service, stopped at one exact moment while writing, could keep a second's
  measurements but lose the session or episode record that belongs to them.

## 0.1.361 - 2026-10-16

- After an upgrade that changes how Perfy reads what limited each second, the service relabels the stored seconds in
  the background, newest first and at low priority, so that Advice, Bottlenecks and Compare follow today's rules for
  your past data too. Advice shows how far it is.
- The relabel pauses while you play or use VR, while memory or the data disk is the limit, and on battery, and it
  never reads the stored data at the same time as an Advice evaluation, so Perfy stays within its memory budget.
- Perfy's own cost on Sensors & coverage and in doctor names the time spent relabelling while it runs.

## 0.1.358 - 2026-10-15

- The Now tile graphs show the last 5 minutes as the tile background: one filled area through every second, on a
  scale that starts at zero and moves in steps of 1, 2 or 5. Drawn values no longer jump; tile texts are brighter and
  never cut.
- History and Timeline are now Measurements and Bottlenecks, linked both ways ("Show in Measurements", "What
  limited this?"). On Bottlenecks, "Details" is an on/off button, each workload has its own colour, and both toggles
  start off and are remembered.
- A drive, network adapter or graphics card that stopped reporting (an unplugged USB stick) is one calm line instead
  of rows of warnings, and comes back by itself.
- Refresh on Advice reads again what you can fix (services, power plan, pagefile, Game Mode): starting a stopped
  service clears its item at once. Every advised item now says what to do, or is shown as information.
- The Hardware support card saves the redacted report to your Documents folder with one button, instead of a
  command to type.
- The Power tile has a power supply loss line, so that its parts add up to the wall power; after Reconnect it and the
  session line keep their layout while current data arrives.
- Compare starts on the change that can affect performance and names devices instead of raw ids; Components hides
  unconnected board inputs and its columns fit the numbers.
- The CPU card names its table columns more clearly, shows clocks below 1 GHz in MHz and explains why a CCD can
  read above Tctl.

## 0.1.352 - 2026-10-15

- Perfy now knows Intel processors and Ryzen processors without V-Cache: P-cores, E-core clusters and CCDs are named
  as such, Intel temperatures and power limits are prepared (read once PawnIO's Intel module is on), and the
  classifier names long- and short-term power limits, current limit and PROCHOT.
- Sensors & coverage starts with Hardware support: for each component, whether Perfy supports it fully, in part or
  not, what is missing and why, and how to report it on Perfy's GitHub project page. Now shows a line you can
  dismiss while support is partial.
- Advice knows more processors: Intel microcode, unused integrated graphics memory, Game Mode and the power plan on
  P-core and E-core processors, games on the E-cores, power limits and PROCHOT, with wording per processor family.
- Advice says when the cooling lowers the all-core clock, with the clock at the start, the clock at the temperature
  limit and what the processor reaches from a cool start; time at a power limit is not blamed on the cooler.
- A game held steady by its own frame limiter is shown as capped, not as limited by one processor thread. Advice
  suggests a higher-refresh display only when it would give at least 10 % more frames per second.
- The side bar shows how many pieces of advice are to act on next to Advice, for example "Advice (5)", in the warning
  colour when one of them is an alert.
- The 15-minute graphs under the tiles on Now are labelled "15 min" and "now" and show the time and value under the
  pointer; the Storage tile follows the drive with the highest average activity over the 15 minutes.
- After Reconnect or a service restart the window waits for current data instead of showing stale ages; About no
  longer shows an empty Unreleased section; the power cost reads in EUR when no unit is set.

## 0.1.333 - 2026-10-15

- The estimated wall power is a tile on Now (a 5-second mean, its split, today's energy and cost), and its History and
  session energy are now the same in every view and over every range. The rest-of-PC allowance rises smoothly with load.
- Describe your power supply in Settings by its rated power and its certification (80 PLUS or Cybenetics ETA); Perfy
  uses the generic efficiency curve of that certification.
- The 3D V-Cache CCD is marked "CCD 0 (V-Cache)" wherever Perfy names a CCD: hovers, tables, tiles, charts and
  Components.
- Advice is prepared about three times faster on a few weeks of data, and `perfy report --at <time>` no longer times
  out.
- Advice has a new SSD check: it says when a nearly full SSD writes slower than it did when emptier, with both speeds
  and fill levels. Perfy now records how full each drive is, every minute.

## 0.1.327 - 2026-10-14

- Advice opens at once instead of timing out after a few weeks of data: the service prepares it in the background
  every 10 minutes, and the page says how old it is. Each item says in plain language what was measured, why it
  limits you, what to expect and how sure Perfy is.
- Choose your power supply in Settings to see the PC's estimated wall power on Now, its energy per day in History
  and per session in Sessions & events, with an optional price per kWh.
- Sensors & coverage shows Perfy's own cost: the collector's CPU in ms per second, as a share of one core and of the
  whole CPU, with its memory.
- Change lists show setting changes, notes and runs first, fold minor changes and say how many they leave out.
  Compare names each change by what changed.
- Drive health reads in words. Components and the Timeline list the discrete graphics card first, and the History
  heat strip marks the CCD with the 3D V-Cache.
- The Timeline covers the whole range when it holds many short runs and shows other workloads as filtered out when
  you choose one. Filters list only the kinds of use you have.
- Errors from the service read as sentences on every page, and the command-line checks say when the store still has
  its old name.

## 0.1.313 - 2026-10-14

- Purchase advice is sized to your machine: RAM from your typical daily peak, installed memory type and modules;
  graphics memory from what a game or model used in a typical session. Nothing is advised when the need fits, or
  when one try or a stress test such as OCCT made the peak.
- The pagefile advice uses the second-highest daily commit peak of the week, never exceeds your RAM, and names the
  program behind an unusual peak. Memory, commit and cooler advice leave out the time a stress test runs.
- Advice for games held back by one thread says whether the 3D V-Cache die ran the game and shows only the fix that
  applies. Games are recognised while you look at Perfy on another screen, and from 10 fps when they draw full
  screen or keep the graphics card near full load.
- Advice no longer lists a workload seen for less than 10 minutes without advice, drops the mean confidence from the
  evidence line, and keeps loading after many hours of games.
- The service uses much less CPU while the window is open, and a busy service is shown as busy (values kept, asked
  again) instead of an error. A sensor source that keeps failing is tried again every 10 minutes.
- Compare names each change by what changed ("Memory speed 4800 -> 6000 MT/s, 2 modules"), and Sessions lists the
  longest sessions of the whole range.
- On Now, headings align with their values and the small graphs and bars span their tile. Sensors & coverage warns
  when a part of the collector keeps failing and shows each CCD's level 3 cache, with the 3D V-Cache CCD marked.
- Settings lists every unit the window writes. A store file held open by another program is named as the reason when
  it cannot be renamed.

## 0.1.302 - 2026-10-13

- Advice no longer shows progress bars for every kind of use: each card says how much it is based on while
  that is still short, and kinds of use Perfy has not seen are not mentioned.
- The tiles at the top of Now have one height per row, and their main value is never cut: memory reads
  "37.2 / 61.6 GiB".
- A new Sessions & events page lists each session with what limited it, its peaks, top programs, frame rates and
  episodes, and the changes, notes, runs and sleeps of the period. Advice items have a Show sessions button.
- The Timeline no longer lists runs, episodes and sessions under the lanes. Click a part of a lane, or step with
  Left and Right, to see its time span, workload, limiter, confidence and top programs in the Explain panel, with a
  button that opens it in Sessions & events.
- The window now opens fully on screen: the first time it takes about 80 % of the screen it starts on, centred, and
  after that it reopens where you left it, also maximized, as long as enough of it would be visible on a connected
  screen.
- The cards on Now (CPU, graphics card, memory, frame timing, drives, network) now have the same height within a row
  and no longer change height as values change.

## 0.1.299 - 2026-10-13

- Now has a Pause button that holds the shown values until you resume. Its tables and tiles keep their shape while
  values change, NVIDIA graphics cards are shown next to AMD ones, and a dedicated graphics card is listed before an
  integrated one.
- History has a View row: an Overview and views that each answer one question about the PC. Its graphs share the
  same left and right edges. On the Timeline, the Runs section scrolls with the page and the longest range works.
- A new Components page shows each part of the PC with its description, live values and health. Settings, About
  has a Changelog button that shows this list.
- Perfy recognises local AI inference: where the model sits (video memory or spilling into system memory), what
  limits it, and what to change first. Now shows an AI card and the Timeline an AI phase lane.
- Advice shows the period behind each item, how shares and headroom changed over the days, peak video memory per
  game, a link to the matching range in History, and a warning when the SoC voltage peak exceeds 1.30 V. Compare keeps
  BIOS and memory changes ahead of minor ones.
- Under full load the window says "The service is busy", keeps the last values and the connection, and asks again.
  A page that fails to draw shows a short notice while the other pages keep working.
- Storage moves to its final format (v1, file perfy.db) at the first start after the upgrade: the service starts
  at once and converts older data in the background. Process data takes about 30 % less space, and unused space is
  given back to the disk every night.
- The hardware parts are hardened: implausible readings are kept apart from statistics, floods of records and
  requests are limited, a part that keeps failing is retried with a pause, and a slow query no longer holds the
  service.

## 0.1.233 - 2026-10-10

Summary of the releases after 0.1.220 up to 0.1.233.

- Advice and the top bar read more clearly: GiB with one decimal, MHz below 1 GHz, a steady top-bar text and
  lower-case confidence words.
- The Timeline gets a Strip selector (per second, 1, 5 and 30 minutes) with the limiter shares of each strip on hover.
- Compare uses only like quantities over 60-second means, and Sensors & coverage lists lasting gaps.
- Settings moves into the side bar after a separator, and workloads are named in plain words everywhere.
- The live limiter line shows labelled fields, with the drive by letter and medium and the name of the limiting device.
- Sources that are listed as working but have no data are flagged, and a series without a reading says why. Disks, GPUs
  and Wi-Fi adapters that appear or reconnect later are described again.
- Colours follow the reason of a source: a warning is a coloured dot with plain text, an NVMe critical warning or low
  spare is coloured, and early signals stay out of the warning colour.
- Now, History, Advice and Compare fit in a window 640 points wide.

## 0.1.220 - 2026-10-10

Summary of the releases after 0.1.143 up to 0.1.220.

- Each graphics card and each drive is a named block on Now with its own columns. The discrete GPU is shown first.
- Memory, storage, network and frame tiles say what they show: installed and reserved memory, the drive, both network
  directions, and why nothing is captured. Drive amounts are in GB and MB.
- Times, durations and large numbers are written as people read them, with a real minus sign and a named time zone and
  unit rows in Settings. Ctrl+digit page shortcuts work on non-QWERTY keyboards, and the text size can be set to
  100, 115 or 130 %.
- The Timeline shows default charts when none are stored, names GPU and disk lanes, and can follow the clock. Followed
  ranges ask again as time passes.
- Frame capture no longer restarts during a game, and the reason of each stop or target change is logged.
- Advice and Compare name GPUs and disks, group changes by second and device, and say which condition of an evidence
  minimum a workload misses.
- Motherboard readings are retried once when another monitor holds the hardware bus, and the last reading is kept
  through one busy cycle.
- Explain traces and event texts are worded for users, and an expected absence is said once, naming what is missing.

## 0.1.143 - 2026-10-06

Summary of the releases after 0.1.134 up to 0.1.143.

- About, the command line and the report show the version and the build, for example 0.1.143 (5dd5f34).
- With the optional hardware module, Perfy reads motherboard fan speeds and voltages, per-core-complex CPU temperatures
  and memory module temperatures. The motherboard values were checked against HWiNFO, and inputs that are not
  connected are hidden.
- Capturing frame timings in a game costs the service less processor time.
- Advice uses a database of BIOS and microcode facts, and knows more about the machine from its system information.
- The installer can be upgraded by a double-click from any folder, and its setup dialog shows whether the AMD
  monitoring SDK is present.

## 0.1.134 - 2026-10-06

Summary of the releases from 0.1.123 to 0.1.134.

- The window gets a review pass: navigation with keyboard shortcuts, a History range bar with a navigator and gap
  marks, a unit picker, a per-core CPU chart, and a Timeline and Explain page showing what limited the PC and when.
- Games are detected from the per-process GPU use, and the foreground app of the signed-in user names the frame-timing
  target.
- Detail cards on Now for the CPU limits, per-core-complex values, memory modules, GPU, board, fans, cooler and frame
  timing.
- The agent restarts correctly after an upgrade, and the broker keeps its access to hardware readings only while it
  needs them.
- A Health section reports the size of the database and the service's own cost.

## 0.1.113 - 2026-10-05

Summary of the releases 0.1.86 to 0.1.113.

- First releases. A background service records CPU, memory, GPU, disks, network and per-process values once per
  second into a compact local database, with day and hour summaries and a retention limit. Nothing leaves the PC.
- The window opens over a protected pipe and has Now, History, Sensors & coverage, Settings and Compare pages, with
  automatic, dark and light colour modes.
- Day-0 advice checks memory speed and timings, BIOS and microcode age, power plan, large-address (BAR) setting, disk
  and PATH hygiene, and a report command writes a redacted Markdown report.
- The service labels the workload (game, VR, build, AI model) and the limiting part once per second, and keeps limiter
  episodes and workload sessions.
- The service, the helper tools and the window never open a path that can reach the network.
- A per-user agent adds the foreground app, input idle time and AMD graphics sensors.
- Optional features: frame timing in games with a bundled, hash-checked PresentMon, and a hardware broker for Ryzen
  CPU limits and per-core-complex values.
- The installer is a per-machine package with the features Core, FrameTiming and Broker.
