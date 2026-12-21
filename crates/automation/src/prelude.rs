//! Lua fragment that sets up the scripts' environment (minimal `aegisub` API).
//!
//! Runs once when the host is created. It defines:
//! - `__snapcue_make_subs(lines)`: wraps the line table in the `subs` object
//!   with Automation 4 semantics (`n`, `#subs`, `__index`/
//!   `__newindex` with negative/zero indices, `append`, `insert`, `delete`,
//!   `deleterange`) and the `actor`/`name` aliases of each line.
//! - `__snapcue_entries`: registry of declared macros/filters.
//! - `aegisub.register_macro` / `register_filter` / `log` / `progress` /
//!   `cancel` / `parse_karaoke_data` / `dialog`.
//!
//! `aegisub.log`/`debug.out` follow Automation 4: optional numeric level
//! (messages above the trace level are not recorded) and strict
//! Lua `printf` format when there are more arguments (an invalid format
//! is an error). `parse_karaoke_data` is a Lua port of the karaoke parser
//! (`ParseKaraokeSyllables`): level 0 is always empty and there is one entry per syllable
//! with `duration`/`start_time`/`end_time`/`tag`/`text`/`text_stripped`.

/// Lua 5.1 (LuaJIT with 5.2 compatibility), same API as the scripts of
/// Automation 4.
pub(crate) const PRELUDE: &str = r#"
-- Cancellation hooks must be able to fire: no compiled JIT.
if jit ~= nil then jit.off() end

do
  -- ------------------------------------------------------------- lines ----
  local wrap_line = function(t)
    return setmetatable(t, {
      __index = function(self, k)
        if k == "actor" then return rawget(self, "name") end
        return nil
      end,
      __newindex = function(self, k, v)
        if k == "actor" then rawset(self, "name", v) else rawset(self, k, v) end
      end,
    })
  end

  __snapcue_entries = {}

  -- ------------------------------------------------- `subs` object (A4) ----
  -- The `data` table is the same one the host builds: the script changes it
  -- through the object and the host reads it back when finished.
  __snapcue_make_subs = function(data)
    for i = 1, #data do data[i] = wrap_line(data[i]) end

    local methods = {}

    local function check(index, limit)
      if type(index) ~= "number" or index < 1 or index > limit then
        error("subs: index out of range (" .. tostring(index) .. ")")
      end
    end

    -- Default section of a line without `section` (as in Automation 4).
    local function default_section(class)
      if class == "style" then return "[V4+ Styles]" end
      if class == "info" then return "[Script Info]" end
      return "[Events]"
    end

    -- `append` groups by section: each line goes at the end of its section and
    -- sections appear in the order of their first use, with their `head` header.
    methods.append = function(line)
      if line == nil then error("subs.append: missing line") end
      local section = rawget(line, "section")
      if section == nil or section == "" then section = default_section(line.class) end
      line.section = section
      local wrapped = wrap_line(line)
      local insert_at = nil
      for i = 1, #data do
        if rawget(data[i], "section") == section then insert_at = i end
      end
      if rawget(line, "class") == "head" then
        if insert_at == nil then
          data[#data + 1] = wrapped
        else
          table.insert(data, insert_at + 1, wrapped)
        end
      elseif insert_at == nil then
        data[#data + 1] = wrap_line({ class = "head", section = section, raw = section })
        data[#data + 1] = wrapped
      else
        table.insert(data, insert_at + 1, wrapped)
      end
    end

    methods.insert = function(index, line)
      if line == nil then error("subs.insert: missing line") end
      if type(index) ~= "number" or index < 1 or index > #data + 1 then
        error("subs.insert: index out of range (" .. tostring(index) .. ")")
      end
      table.insert(data, index, wrap_line(line))
    end

    methods.delete = function(index, count)
      count = count or 1
      if type(count) ~= "number" or count < 1 then
        error("subs.delete: invalid count (" .. tostring(count) .. ")")
      end
      check(index, #data)
      if index + count - 1 > #data then
        error("subs.delete: range out of bounds (i=" .. tostring(index) .. ", n=" .. tostring(count) .. ")")
      end
      for _ = 1, count do table.remove(data, index) end
    end

    methods.deleterange = function(first, last)
      if type(last) ~= "number" then last = first end
      check(first, #data)
      check(last, #data)
      if last < first then return end
      methods.delete(first, last - first + 1)
    end

    local subs = {}
    setmetatable(subs, {
      __index = function(_, key)
        if type(key) == "number" then
          check(key, #data)
          return data[key]
        end
        if key == "n" then return #data end
        return methods[key]
      end,
      __newindex = function(_, key, value)
        if type(key) ~= "number" then
          error("subs: only numeric indices can be assigned (got '" .. tostring(key) .. "')")
        end
        if key < 0 then
          methods.insert(-key, value)
        elseif key == 0 then
          methods.append(value)
        elseif value == nil then
          methods.delete(key)
        else
          check(key, #data)
          data[key] = wrap_line(value)
        end
      end,
      __len = function() return #data end,
      __ipairs = function() return ipairs(data) end,
      __pairs = function() return pairs(data) end,
    })
    return subs
  end

  -- ------------------------------------------- karaoke --
  local function karaoke_tags(body)
    local tags = {}
    local position = 1
    while position <= #body do
      local s, e, name = body:find("^\\(%a+)", position)
      if not s then
        local generic_s, generic_e = body:find("^\\([%a%d]+)", position)
        if not generic_s then break end
        name = body:sub(generic_s + 1, generic_e)
        s, e = generic_s, generic_e
      end
      local after = e + 1
      local params = ""
      local parenthesized = false
      if body:sub(after, after) == "(" then
        local close = body:find(")", after, true)
        if close then
          params = body:sub(after + 1, close - 1)
          after = close + 1
          parenthesized = true
        end
      else
        local _, pe, number = body:find("^(%d+%.?%d*)", after)
        if pe then
          params = number
          after = pe + 1
        end
      end
      tags[#tags + 1] = { name = name, params = params, parenthesized = parenthesized }
      position = after
    end
    return tags
  end

  local parse_karaoke_data = function(text)
    text = tostring(text or "")
    local syllables = {}
    local plain = ""
    local overrides = {}
    local duration = 0
    local start_time = 0
    local tag_type = "\\k"
    local in_tag = false

    local function close()
      local positions = {}
      for position in pairs(overrides) do positions[#positions + 1] = position end
      table.sort(positions)
      local parts = {}
      local index = 1
      for _, position in ipairs(positions) do
        parts[#parts + 1] = plain:sub(index, position - 1)
        parts[#parts + 1] = overrides[position]
        index = position
      end
      parts[#parts + 1] = plain:sub(index)
      syllables[#syllables + 1] = {
        duration = duration,
        start_time = start_time,
        end_time = start_time + duration,
        tag = tag_type,
        text = table.concat(parts),
        text_stripped = plain,
      }
      plain = ""
      overrides = {}
    end

    local position = 1
    while position <= #text do
      local open = text:find("{", position, true)
      if not open then
        plain = plain .. text:sub(position)
        break
      end
      if open > position then
        plain = plain .. text:sub(position, open - 1)
      end
      local close_brace = text:find("}", open, true)
      if not close_brace then
        plain = plain .. text:sub(open)
        break
      end
      local body = text:sub(open + 1, close_brace - 1)
      if body:sub(1, 1) == "\\" or body:find("\\", 1, true) then
        for _, tag in ipairs(karaoke_tags(body)) do
          local lower = tag.name:lower()
          if lower:sub(1, 1) == "k" then
            if in_tag then
              overrides[#plain + 1] = (overrides[#plain + 1] or "") .. "}"
              in_tag = false
            end
            local name = tag.name
            if name == "K" then name = "kf" end
            if duration > 0 or plain ~= "" then close() end
            tag_type = "\\" .. name
            start_time = start_time + duration
            duration = math.floor((tonumber(tag.params) or 0) * 10)
          else
            local rendered = "\\" .. tag.name
            if tag.params ~= "" then
              if tag.parenthesized then
                rendered = rendered .. "(" .. tag.params .. ")"
              else
                rendered = rendered .. tag.params
              end
            end
            local at = #plain + 1
            if not in_tag then
              overrides[at] = (overrides[at] or "") .. "{"
              in_tag = true
            end
            overrides[at] = (overrides[at] or "") .. rendered
          end
        end
        if in_tag then
          overrides[#plain + 1] = (overrides[#plain + 1] or "") .. "}"
          in_tag = false
        end
      else
        -- Block without tags (`{comment}`): kept as text.
        plain = plain .. text:sub(open, close_brace)
      end
      position = close_brace + 1
    end
    close()

    -- Level 0 always exists (as in Automation 4) and is empty.
    local result = { [0] = { duration = 0, start_time = 0, end_time = 0, tag = "", text = "", text_stripped = "" } }
    for index, syllable in ipairs(syllables) do result[index] = syllable end
    return result
  end

  -- -------------------------------------------------------- `aegisub` API ---
  aegisub = aegisub or {}

  aegisub.register_macro = function(name, description, func)
    if type(name) ~= "string" or name == "" then error("automation: macro without a name") end
    if type(func) ~= "function" then error("automation: '" .. tostring(name) .. "' has no function") end
    __snapcue_entries[#__snapcue_entries + 1] = {
      name = name, description = tostring(description or ""), kind = "Macro", func = func,
    }
  end

  aegisub.register_filter = function(name, description, priority, func, conf)
    if type(priority) == "function" and func == nil then
      func = priority
      priority = 0
    end
    if type(name) ~= "string" or name == "" then error("automation: filter without a name") end
    if type(func) ~= "function" then error("automation: '" .. tostring(name) .. "' has no function") end
    __snapcue_entries[#__snapcue_entries + 1] = {
      name = name, description = tostring(description or ""), kind = "Filter", func = func, conf = conf,
    }
  end

  -- `aegisub.log([level,] fmt, ...)` like Automation 4: if the first
  -- argument is a number it is the level (messages above the trace level are
  -- not recorded); with more arguments the rest goes through Lua's printf
  -- format, and an invalid format **is an error** (it is not concatenated).
  local function log_impl(...)
    local args = { ... }
    local level = nil
    if type(args[1]) == "number" then
      level = args[1]
      table.remove(args, 1)
    end
    local message
    if #args <= 1 then
      message = tostring(args[1] == nil and "" or args[1])
    else
      local unpack_args = unpack or table.unpack
      message = string.format(args[1], unpack_args(args, 2))
    end
    __snapcue_log(message, level)
  end

  aegisub.log = log_impl
  aegisub.debug = aegisub.debug or {}
  aegisub.debug.out = log_impl

  aegisub.set_undo_point = function(name) end

  -- Text measurement: deterministic approximation (does not use libass) so that
  -- scripts that query it work; see the documentation.
  aegisub.text_extents = function(style, text)
    return __snapcue_text_extents(style, text)
  end

  -- No video loaded: Automation 4 returns both values or nothing.
  aegisub.video_size = function() return nil end

  aegisub.parse_karaoke_data = function(line)
    local text
    if type(line) == "table" then text = rawget(line, "text") else text = line end
    if type(text) ~= "string" then
      error("aegisub.parse_karaoke_data: expected a line or a text")
    end
    return parse_karaoke_data(text)
  end

  include = function(name) return __snapcue_include(name) end

  aegisub.progress = {
    task = function() end,
    title = function() end,
    set = function() end,
    is_cancelled = function() return __snapcue_cancelled() end,
  }

  aegisub.cancel = function() error("__snapcue_cancel__") end

  aegisub.dialog = {
    display = function(config, buttons, button_names)
      if type(config) ~= "table" then
        error("aegisub.dialog.display: missing controls table")
      end
      return __snapcue_dialog(config, buttons, button_names)
    end,
    input = function(config)
      if type(config) ~= "table" then
        error("aegisub.dialog.input: missing controls table")
      end
      local button, results = __snapcue_dialog(config, nil, nil)
      if button == true then return results end
      return nil
    end,
    open = function(title, default_file, default_dir, wildcards, multiple, _must_exist)
      local initial = tostring(default_file or default_dir or "")
      local button, results = __snapcue_dialog({
        { class = "label", label = tostring(title or "Open file") },
        { class = "edit", name = "__file_open", label = "Archivo:", value = initial, hint = tostring(wildcards or "") },
      }, nil, nil)
      if button == true and type(results) == "table" and type(results.__file_open) == "string" and results.__file_open ~= "" then
        if multiple == true then return { results.__file_open } end
        return results.__file_open
      end
      return nil
    end,
    save = function(title, default_file, default_dir, wildcards, _dont_prompt)
      local initial = tostring(default_file or default_dir or "")
      local button, results = __snapcue_dialog({
        { class = "label", label = tostring(title or "Save file") },
        { class = "edit", name = "__file_save", label = "Archivo:", value = initial, hint = tostring(wildcards or "") },
      }, nil, nil)
      if button == true and type(results) == "table" and type(results.__file_save) == "string" and results.__file_save ~= "" then
        return results.__file_save
      end
      return nil
    end,
  }
end
"#;
