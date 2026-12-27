-- Lua 5.1. In-memory SDK fixture, no real catalog or file access.
local function photo(name, flag, stars, virtual)
    return {
        path = name, pickStatus = flag, rating = stars, isVirtualCopy = virtual,
        getRawMetadata = function(self, key) return self[key] end,
        setRawMetadata = function(self, key, value)
            assert(writing and (key == "pickStatus" or key == "rating"))
            self[key] = value
        end
    }
end

local catalog = {
    getTargetPhoto = function() return selected[1] end,
    getTargetPhotos = function() return selected end,
    withWriteAccessDo = function(self, name, fn)
        writes = writes + 1
        writing = true
        fn()
        writing = false
        return "executed"
    end
}

function setup(case, a, b, c)
    writes, confirms, writing = 0, 0, false
    files = {["A.xmp"] = a, ["B.xmp"] = b, ["C.xmp"] = c,
             ["A.ARW"] = "raw", ["B.arw"] = "raw", ["C.ARW"] = "raw", ["A.JPG"] = "jpg"}
    photos = {photo("A.ARW", 0, 2), photo("B.arw", 1, 4), photo("C.ARW",-1,5),
              photo("A.JPG", 0, 5), photo("A.ARW", 0, 2, true)}
    selected = photos
    if case == "empty" then selected = {} end
    if case == "no_raw" then files["A.ARW"] = nil end
    if case == "comment" then
        files["A.xmp"] = a:gsub('xmp:Rating="5"', 'xmp:Rating="2"') .. '<!-- xmp:Rating="5" -->'
    end
    if case == "oversize" then files["A.xmp"] = a .. string.rep(" ", 4194305) end
    if case == "selection" then
        for i = 6, 32 do photos[i] = photo("test.JPG",0,1) end
    end
    return {
        LrApplication = {activeCatalog = function() return catalog end},
        LrDialogs = {
            message = function(title, msg, severity) assert(severity ~= "critical", msg) end,
            confirm = function()
                confirms = confirms + 1
                if case == "changed" then files["A.xmp"] = b end
                if case == "gone" then files["A.ARW"] = nil end
                if case == "edited" then photos[1].rating = 3 end
                if case == "moved" then photos[1].path = "B.arw" end
                if case == "cancel" or case == "ok" then return case end
                return "other"
            end
        },
        LrDigest = {SHA256 = {digest = sha256}},
        LrTasks = {pcall = pcall, startAsyncTask = function(fn) fn() end, yield = function()
            if case == "selection" then selected = {photos[2]} end
        end},
        LrFileUtils = {
            exists = function(path) if files[path] then return "file" end end,
            fileAttributes = function(path) return {fileSize = #files[path]} end,
            readFile = function(path)
                assert(#files[path] <= 4194304, "oversized XMP was read")
                return files[path]
            end
        }
    }
end

function import(name) return assert(sdk[name], name) end
