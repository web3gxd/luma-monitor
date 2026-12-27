local catalog = import("LrApplication").activeCatalog()
local dialogs = import("LrDialogs")
local tasks = import("LrTasks")
local files = import("LrFileUtils")
local sha256 = import("LrDigest").SHA256

-- Read only LUMA's exact packet. Re-exporting the XMP in another editor cancels the handoff.
local function selection(photo)
    if photo:getRawMetadata("isVirtualCopy") then return end
    local path = photo:getRawMetadata("path")
    if not path or not path:lower():match("%.arw$") or files.exists(path) ~= "file" then return end
    local sidecar = path:sub(1, -5) .. ".xmp"
    if files.exists(sidecar) ~= "file" then return end
    local attr = files.fileAttributes(sidecar)
    if not attr or not attr.fileSize or attr.fileSize > 4194304 then return end
    local data = files.readFile(sidecar)
    if not data or #data ~= attr.fileSize then return end
    local header, rating, pick, digest, body =
        data:match("^(<%?luma%-selection ([0-5]) (%-?[01])%?>\n)<%?luma%-sha256 (%x+)%?>\n()")
    if not digest or #digest ~= 64 then return end
    local actual = sha256.digest(header .. data:sub(body))
    if actual:lower() ~= digest then return end
    return {photo = photo, path = path, stars = tonumber(rating), flag = tonumber(pick), digest = digest,
            oldStars = photo:getRawMetadata("rating") or 0, oldFlag = photo:getRawMetadata("pickStatus") or 0}
end

local function run()
    if not catalog:getTargetPhoto() then
        dialogs.message("Отбор LUMA", "Выдели оригиналы ARW в библиотеке.")
        return
    end
    local changes, flags, stars, skipped = {}, 0, 0, 0
    for i, photo in ipairs(catalog:getTargetPhotos()) do
        local ok, m = tasks.pcall(selection, photo)
        if not ok then
            skipped = skipped + 1
        elseif m and (m.oldFlag ~= m.flag or m.oldStars ~= m.stars) then
            changes[#changes + 1] = m
            if m.oldFlag ~= m.flag then flags = flags + 1 end
            if m.oldStars ~= m.stars then stars = stars + 1 end
        end
        if i % 30 == 0 then tasks.yield() end
    end
    if #changes == 0 then
        dialogs.message("Отбор LUMA", "Новых отметок LUMA нет. Ошибок чтения — " .. skipped)
        return
    end
    local choice = dialogs.confirm("Отбор LUMA",
        "Изменятся флаги у " .. flags .. " кадров. Отличаются оценки у " .. stars ..
        ". Проявка останется прежней. Применить отметки из XMP?",
        "Только флаги", "Отмена", "Флаги и звёзды")
    if choice ~= "ok" and choice ~= "other" then return end
    local both = choice == "other"

    -- Avoid disk I/O under the catalog write lock. Reject files changed during the dialog.
    local ready, total = {}, 0
    for i, m in ipairs(changes) do
        if both or m.oldFlag ~= m.flag then
            local ok, fresh = tasks.pcall(selection, m.photo)
            if ok and fresh and fresh.digest == m.digest and fresh.path == m.path then
                ready[#ready + 1] = m
            else
                skipped = skipped + 1
            end
        end
        if i % 30 == 0 then tasks.yield() end
    end
    if #ready > 0 then
        catalog:withWriteAccessDo("Отбор LUMA", function()
            local current = {}
            if catalog:getTargetPhoto() then
                for _, photo in ipairs(catalog:getTargetPhotos()) do
                    if not photo:getRawMetadata("isVirtualCopy") then
                        current[photo:getRawMetadata("path")] = true
                    end
                end
            end
            for _, m in ipairs(ready) do
                local photo = m.photo
                if current[m.path] and photo:getRawMetadata("path") == m.path and
                   not photo:getRawMetadata("isVirtualCopy") and
                   (photo:getRawMetadata("pickStatus") or 0) == m.oldFlag and
                   (not both or (photo:getRawMetadata("rating") or 0) == m.oldStars) then
                    if m.oldFlag ~= m.flag then photo:setRawMetadata("pickStatus", m.flag) end
                    if both and m.oldStars ~= m.stars then
                        photo:setRawMetadata("rating", m.stars > 0 and m.stars or nil)
                    end
                    total = total + 1
                else
                    skipped = skipped + 1
                end
            end
        end)
    end
    dialogs.message("Отбор LUMA", "Обновлено кадров — " .. total .. ". Пропущено из-за изменений или ошибок — " .. skipped)
end

tasks.startAsyncTask(function()
    local ok, err = tasks.pcall(run)
    if not ok then dialogs.message("Отбор LUMA", tostring(err), "critical") end
end)
