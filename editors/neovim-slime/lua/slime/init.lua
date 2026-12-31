local M = {}

local defaults = {
  cmd = { "slime", "lsp" },
  inlay_hints = true,
  format_on_save = false,
}

local function find_root(fname)
  local hit = vim.fs.find({ "slime.toml", ".git" }, { upward = true, path = fname })[1]
  return hit and vim.fs.dirname(hit) or vim.fs.dirname(fname)
end

local function active_client(bufnr)
  local clients = vim.lsp.get_clients({ bufnr = bufnr, name = "slime-lsp" })
  return clients[1]
end

local function cursor_params(bufnr)
  local row, col = unpack(vim.api.nvim_win_get_cursor(0))
  return {
    textDocument = { uri = vim.uri_from_bufnr(bufnr) },
    position = { line = row - 1, character = col },
  }
end

local function request_custom(method, params, cb)
  local bufnr = vim.api.nvim_get_current_buf()
  local client = active_client(bufnr)
  if not client then
    vim.notify("slime-lsp is not attached to this buffer", vim.log.levels.WARN)
    return nil
  end
  return client:request(method, params or cursor_params(bufnr), cb, bufnr)
end

local function apply_workspace_edit(edit)
  if not edit then
    return
  end
  local enc = "utf-16"
  vim.lsp.util.apply_workspace_edit(edit, enc)
end

function M.explain_type(cb)
  request_custom("slime/explainType", cursor_params(vim.api.nvim_get_current_buf()), function(err, res)
    if err then
      vim.notify("Slime explainType failed: " .. tostring(err.message), vim.log.levels.ERROR)
    elseif cb then
      cb(res)
    else
      vim.notify(vim.inspect(res), vim.log.levels.INFO)
    end
  end)
end

function M.refactor(kind, extra, cb)
  local bufnr = vim.api.nvim_get_current_buf()
  local params = vim.tbl_extend("force", cursor_params(bufnr), { kind = kind }, extra or {})
  request_custom("slime/refactorPreview", params, function(err, res)
    if err then
      vim.notify("Slime refactor failed: " .. tostring(err.message), vim.log.levels.ERROR)
      return
    end
    if cb then
      cb(res)
    elseif res and res.edit then
      apply_workspace_edit(res.edit)
    else
      vim.notify(vim.inspect(res), vim.log.levels.INFO)
    end
  end)
end

function M.attach(bufnr, opts)
  local cfg = vim.tbl_deep_extend("force", defaults, opts or {})
  local fname = vim.api.nvim_buf_get_name(bufnr)
  if fname == "" then
    return nil
  end
  return vim.lsp.start({
    name = "slime-lsp",
    cmd = cfg.cmd,
    root_dir = find_root(fname),
    on_attach = function(client, buf)
      if cfg.inlay_hints and client:supports_method("textDocument/inlayHint") then
        vim.lsp.inlay_hint.enable(true, { bufnr = buf })
      end
      if cfg.format_on_save then
        vim.api.nvim_create_autocmd("BufWritePre", {
          buffer = buf,
          callback = function()
            vim.lsp.buf.format({ bufnr = buf, id = client.id })
          end,
        })
      end
    end,
  }, { bufnr = bufnr })
end

function M.setup(opts)
  local cfg = vim.tbl_deep_extend("force", defaults, opts or {})
  local group = vim.api.nvim_create_augroup("SlimeNvim", { clear = true })
  vim.api.nvim_create_autocmd("FileType", {
    group = group,
    pattern = "slime",
    callback = function(ev)
      M.attach(ev.buf, cfg)
    end,
  })
  vim.api.nvim_create_user_command("SlimeFormat", function()
    vim.lsp.buf.format({ async = false })
  end, {})
  vim.api.nvim_create_user_command("SlimeExplainType", function()
    M.explain_type()
  end, {})
  vim.api.nvim_create_user_command("SlimeOrganizeImports", function()
    M.refactor("organize-imports")
  end, {})
  vim.api.nvim_create_user_command("SlimeAddMatchArms", function()
    M.refactor("add-match-arms")
  end, {})
  vim.api.nvim_create_user_command("SlimeInline", function()
    M.refactor("inline")
  end, {})
  vim.api.nvim_create_user_command("SlimeExtractFunction", function(ev)
    M.refactor("extract-fn", { name = ev.args })
  end, { nargs = 1 })
  vim.api.nvim_create_user_command("SlimeLint", function()
    request_custom("slime/lint", { textDocument = { uri = vim.uri_from_bufnr(0) } }, function(err, res)
      if err then
        vim.notify(tostring(err.message), vim.log.levels.ERROR)
      else
        vim.notify(vim.inspect(res), vim.log.levels.INFO)
      end
    end)
  end, {})
  vim.api.nvim_create_user_command("SlimeTestExplorer", function()
    request_custom("slime/testExplorer", { textDocument = { uri = vim.uri_from_bufnr(0) } }, function(err, res)
      if err then
        vim.notify(tostring(err.message), vim.log.levels.ERROR)
      else
        vim.notify(vim.inspect(res), vim.log.levels.INFO)
      end
    end)
  end, {})
  vim.api.nvim_create_user_command("SlimeProfile", function()
    request_custom("slime/profile", { textDocument = { uri = vim.uri_from_bufnr(0) } }, function(err, res)
      if err then
        vim.notify(tostring(err.message), vim.log.levels.ERROR)
      else
        vim.notify(vim.inspect(res), vim.log.levels.INFO)
      end
    end)
  end, {})
  vim.api.nvim_create_user_command("SlimeDebug", function()
    request_custom("slime/debugConfig", { textDocument = { uri = vim.uri_from_bufnr(0) } }, function(err, res)
      if err then
        vim.notify(tostring(err.message), vim.log.levels.ERROR)
      else
        vim.notify(vim.inspect(res), vim.log.levels.INFO)
      end
    end)
  end, {})
end

return M
