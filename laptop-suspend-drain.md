# Vybíjení baterie ve spánku — ThinkPad P14s Gen 6 AMD

Týká se notebooku `notebookium` (Lenovo 21RV0016CK, BIOS R2XET43W 1.23,
Fedora 45, kernel 7.3). Změřeno 29. 11. 2026. **Záměrně se nic nenasadilo**,
tohle je jen záznam diagnózy a možností, kdyby se to řešilo později.

## Co se děje

Po zavření víka notebook usne (s2idle), ráno se probudí a baterie je o desítky
procent níž. Spánek ale funguje správně. Baterie ubývá konstantní rychlostí
**~1,6 % za hodinu**, to je **~0,9 W** (baterie 56,4 Wh):

| Usnul        | Spánek | Baterie      | Za hodinu |
|--------------|--------|--------------|-----------|
| 24. 11. 16:56 | 13,8 h | 92 → 71 %   | 1,5 %     |
| 25. 11. 08:04 |  2,3 h | 49 → 45 %   | 1,7 %     |
| 26. 11. 15:48 | 41,0 h | 87 → 21 %   | 1,6 %     |
| 28. 11. 11:23 |  5,0 h | 100 → 92 %  | 1,6 %     |
| 28. 11. 23:02 |  9,8 h | 72 → 56 %   | 1,6 %     |

„40 % za noc“ tedy znamená zhruba den a noc v tašce. Víkend vezme dvě třetiny.

## Proč to není chyba spánku

- Platforma umí **jen s2idle** (`/sys/power/mem_sleep` = `[s2idle]`). Klasický
  S3 (`deep`) tenhle AMD ThinkPad nemá a v BIOSu se zapnout nedá.
- SoC se v s2idle dostane do nejhlubšího stavu (s0i3) prakticky celou dobu.
  Noc 28./29. 11.: rezidence 35 200 s z 35 212 s spánku (99,97 %). Žádný
  proces ani zařízení stroj nedrží vzhůru.
- Zbytek je spotřeba platformy ve stavu s0i3: 64 GB RAM v self-refresh, EC,
  USB napájené i ve spánku (BIOS `AlwaysOnUSB = Enable`). Nastavením spánku se
  to k nule nedostane.

Vedlejší pozorování, na spotřebu bez vlivu: po každém zavření víka se stroj
zhruba po 10 s jednou probudí a logind ho za ~25 s uspí znovu. Jednou (28. 11.
19:31, spánek na 1 s) kernel hlásil `amd_pmc: Last suspend didn't reach
deepest state`. U dlouhých spánků se to neobjevuje.

## Jak to změřit znovu

Všechno je jen čtení, nic neuspává:

```bash
cat /sys/power/mem_sleep                          # [s2idle]
sudo cat /sys/kernel/debug/amd_pmc/s0ix_stats     # Residency Time v µs, za poslední spánek
cat /sys/power/suspend_stats/last_hw_sleep        # totéž v µs, bez sudo
journalctl -b -k -o short-iso | grep -E 'PM: suspend (entry|exit)|reach deepest'
sudo cat /var/lib/upower/history-charge-*.dat     # "<unix ts> <procenta> <stav>"
```

Spánek trval od posledního `PM: suspend entry` do `PM: suspend exit`. Jestli je
rezidence v `s0ix_stats` výrazně kratší než tahle doba, je problém v nějakém
zařízení a ne v platformě. Teprve pak má smysl hledat viníka (`amd_pmc_idlemask`,
`/proc/acpi/wakeup`, odpojit USB).

## Možnosti (nic z toho není nasazené)

### 1. Spánek, pak hibernace (`suspend-then-hibernate`)

Po zavření víka normální s2idle s okamžitým probuzením. Po nastavené době
(např. 3 h) se systém sám probudí, uloží RAM na disk a vypne se. Od té chvíle
spotřeba ~0. Jediná varianta, která problém opravdu řeší. Co by to obnášelo:

- **Swapfile** na btrfs, ideálně ve vlastním subvolume (mimo snapshoty, NOCOW):
  `btrfs filesystem mkswapfile --size 64g /swap/swapfile`. 64 GB je bezpečně
  dost; obraz hibernace bývá menší (kernel ho tlačí pod
  `/sys/power/image_size`, ~2/5 RAM). Místa je dost (877 GB volných).
- **Swap musí být aktivní.** logind/systemd odmítne hibernovat bez aktivního
  swapu dost velkého na obraz. To jde proti `steps/06_disable_swap.sh` (zram
  vypnutý záměrně). Aby se do swapu při běžné práci nesahalo, `vm.swappiness`
  nízko (1–10).
- **earlyoom** (`steps/06b_earlyoom.sh`, `-m 6,3`): earlyoom zabíjí, jen když
  dochází paměť **a zároveň** swap. S 64 GB volného swapu by nezasáhl vůbec a
  stroj by místo toho swapoval. Potřeba přidat `-s 100`, aby rozhodovala jen
  paměť.
- **Resume v initrd**: `resume=/dev/mapper/luks-bbe4e226-…` a
  `resume_offset=$(sudo btrfs inspect-internal map-swapfile -r /swap/swapfile)`
  přes `grubby --update-kernel=ALL --args=…`. V dracutu modul `resume`, pak
  `dracut -f`. systemd ≥ 255 si místo umí předat i přes EFI proměnnou
  `HibernateLocation`, ale explicitní cmdline je jistější.
- **Konfigurace**: `/etc/systemd/sleep.conf.d/`: `HibernateDelaySec=3h`.
  `/etc/systemd/logind.conf.d/`: `HandleLidSwitch=suspend-then-hibernate`
  (`HandleLidSwitchExternalPower` / `HandleLidSwitchDocked` nechat na
  `suspend`/`ignore`). Nasadit a **rebootovat**, nerestartovat
  `systemd-logind` z běžící session.
- Hibernace je povolená: Secure Boot je vypnutý, kernel lockdown `[none]`,
  `/sys/power/state` obsahuje `disk`.
- **Ráno po hibernaci**: start ~20–30 s a **heslo k LUKS**. Tenhle notebook
  nemá clevis/tang ani TPM unlock (`/etc/crypttab` jen `none`), na rozdíl od
  desktopu v `luks-tang-setup.md`.
- **Riziko**: hibernace na Strix Point + amdgpu je potřeba jednou ručně
  vyzkoušet (`systemctl hibernate`), až nebude vadit, když se něco pokazí.
  Podle mailing listů na nových AMD platformách není vždy spolehlivá.

Kdyby se to dělalo, patří to do vlastního stepu (rozsah `00–09`, vedle
`06_disable_swap.sh`). Ten by musel umět, že na desktopu swap zůstává vypnutý
a na notebooku ne.

### 2. Vypnout `AlwaysOnUSB` v BIOSu

USB porty pak ve spánku nenapájí zařízení (Logi Bolt přijímač, hub Genesys,
čtečka smartcard). V BIOSu (F1 → Config → USB → Always On USB), nebo přes
`/sys/class/firmware-attributes/thinklmi/attributes/AlwaysOnUSB` (platí po
rebootu). Úspora neznámá, odhadem desetiny wattu, takže problém neřeší.
Vedlejší efekt: telefon se z notebooku ve spánku nenabije. Ostatní budicí
zdroje jsou v pořádku: WoWLAN vypnuté, `WakeOnLAN = Disable`,
`WakeUponAlarm = Disable`.

### 3. Nechat být

Současný stav. Na noc ~15 %, na víkend nechat v nabíječce nebo vypnout.
