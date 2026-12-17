#!/bin/sh
# 把舊目錄配置（/var/lib/mokura、/var/backups/mokura、/etc/mokura、/usr/local/bin）搬到 /opt/mokura。
# 只需執行一次，用 root 在儲存庫根目錄（或含 deploy/ 的資料夾）執行：
#   sh deploy/migrate-to-opt.sh <健康檢查網址，例如 http://127.0.0.1:8787/healthz>
# 舊資料改名為 *.old 保留，搬移前另存一份壓縮檔在 /root。任一步失敗會退回舊配置。
set -eu
health=${1:?請給健康檢查網址}
here=$(cd "$(dirname "$0")" && pwd)
ts=$(date +%Y%m%d-%H%M%S)
save=/root/mokura-premigrate-$ts.tar.gz
work=$(mktemp -d)

[ "$(id -u)" = 0 ] || { echo "要用 root 執行" >&2; exit 1; }
[ ! -e /opt/mokura ] || { echo "/opt/mokura 已存在，停止" >&2; exit 1; }
for p in /var/lib/mokura/vault /var/lib/mokura/git /etc/mokura/mokura.toml /usr/local/bin/mokura-server; do
    [ -e "$p" ] || { echo "找不到 $p，停止" >&2; exit 1; }
done

manifest() { (cd "$1" && find vault -type f -print0 | sort -z | xargs -0 -r sha256sum); }
head_of() { runuser -u mokura -- git --git-dir="$1/git" --work-tree="$1/vault" rev-parse HEAD 2>/dev/null || echo 無版本; }
healthy() {
    i=0
    while [ $i -lt 30 ]; do
        curl -fsS -m 3 "$health" >/dev/null 2>&1 && return 0
        i=$((i + 1)); sleep 1
    done
    return 1
}

echo "== 搬移前狀態備份"
systemctl start mokura-backup.service
echo "== 停止服務"
systemctl stop mokura-backup.timer mokura.service

done_ok=0
rollback() {
    [ $done_ok = 1 ] && return
    echo "!! 搬移失敗，退回舊配置" >&2
    systemctl stop mokura.service || true
    for d in /var/lib/mokura /var/backups/mokura /etc/mokura; do
        [ -e "$d" ] || mv "$d.old" "$d" || true
    done
    tar -xzf "$save" -C / etc/systemd/system usr/local || true
    usermod --home /var/lib/mokura mokura || true
    [ ! -e /opt/mokura ] || mv /opt/mokura "/opt/mokura.failed-$ts"
    systemctl daemon-reload
    systemctl start mokura.service mokura-backup.timer || true
}
trap rollback EXIT

echo "== 封存舊配置到 $save"
(umask 077 && tar -czf "$save" -C / var/lib/mokura var/backups/mokura etc/mokura \
    etc/systemd/system/mokura.service etc/systemd/system/mokura-backup.service \
    etc/systemd/system/mokura-backup.timer usr/local/bin/mokura-server usr/local/bin/mokura \
    usr/local/sbin/mokura-admin)
manifest /var/lib/mokura >"$work/before"
before_head=$(head_of /var/lib/mokura)

echo "== 複製到 /opt/mokura"
install -d -o root -g mokura -m 750 /opt/mokura
install -d -o root -g root -m 755 /opt/mokura/bin
cp -a /var/lib/mokura /opt/mokura/data
cp -a /var/backups/mokura /opt/mokura/backups
cp -a /etc/mokura/. /opt/mokura/
cp -a /usr/local/bin/mokura-server /usr/local/bin/mokura /opt/mokura/bin/
sed -i 's#/var/lib/mokura#/opt/mokura/data#g; s#/var/backups/mokura#/opt/mokura/backups#g; s#/etc/mokura/#/opt/mokura/#g' /opt/mokura/mokura.toml
runuser -u mokura -- git config --file /opt/mokura/data/git/config core.worktree /opt/mokura/data/vault
usermod --home /opt/mokura/data mokura
install -m 755 "$here/mokura-admin" /usr/local/sbin/mokura-admin
install -m 644 "$here/mokura.service" "$here/mokura-backup.service" "$here/mokura-backup.timer" /etc/systemd/system/
systemctl daemon-reload

# 舊資料夾先改名，確保新服務不可能讀到舊路徑
mv /var/lib/mokura /var/lib/mokura.old
mv /var/backups/mokura /var/backups/mokura.old
mv /etc/mokura /etc/mokura.old

echo "== 啟動並檢查"
systemctl start mokura.service
healthy
manifest /opt/mokura/data >"$work/after"
diff "$work/before" "$work/after"
after_head=$(head_of /opt/mokura/data)
[ "$before_head" = "$after_head" ]
runuser -u mokura -- git --git-dir=/opt/mokura/data/git --work-tree=/opt/mokura/data/vault fsck --no-progress
systemctl start mokura-backup.service
systemctl start mokura-backup.timer
# 重啟一次確認不是只靠記憶體內的狀態
systemctl restart mokura.service
healthy

done_ok=1
rm -f /usr/local/bin/mokura-server /usr/local/bin/mokura
count=$(wc -l <"$work/after")
rm -rf "$work"
echo "== 完成：筆記庫檔案 $count 個"
echo "版本 $after_head；封存 $save；舊資料夾保留為 *.old"
