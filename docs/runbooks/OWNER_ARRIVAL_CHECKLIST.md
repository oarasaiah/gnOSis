# Owner Arrival Checklist — R36 Ultra X Delivery Day

1. **Record Delivery & Return Window**: Note exact arrival date and compute **90-day return deadline**.
2. **External Check (NO disassembly)**: Inspect screen, speaker, Wi-Fi, USB-C charging LED, and all buttons (front + 4 rear) on stock OS.
3. **Backup Bundled 128 GB Stock Card (Read-Only)**:
   - Insert bundled 128 GB card into laptop reader; identify exact device via `lsblk -o NAME,SIZE,MODEL,SERIAL,TRAN` (unplug/replug check).
   - Unmount any auto-mounted partitions; run `ddrescue -d -r3` to `/mnt/nas/r36-ultra-x-archive/stock_backups/` + save `sfdisk -d` + first 16 MiB bootloader dump + SHA-256.
   - Set bundled 128 GB card aside untouched (guaranteed rollback medium).
4. **Run Automated Read-Only Inventory**: Run `scripts/arrival_inventory_readonly.sh` if stock Linux shell/SSH is accessible (redacts MACs/serials automatically).
5. **Authorize Spare Dev Card**: Only after backing up your existing 64 GB card (or using a new spare card) and giving explicit formatting approval, proceed to Gate G4 candidate flashing.
