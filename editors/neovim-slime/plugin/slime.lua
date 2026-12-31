if vim.g.loaded_slime_nvim then
  return
end
vim.g.loaded_slime_nvim = true

require("slime").setup()
