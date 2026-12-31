;;; slime-mode.el --- Major mode and LSP integration for Slime -*- lexical-binding: t; -*-

;; Version: 0.1.0
;; Package-Requires: ((emacs "29.1"))
;; Keywords: languages, slime, lsp

;;; Commentary:
;; Connects `.slime` buffers to `slime lsp` via built-in Eglot (or lsp-mode),
;; providing completion, rename, signature help, inlay hints, formatting,
;; linting, semantic refactors, test explorer, profiler, and DAP debug config.

;;; Code:

(defgroup slime nil
  "Slime language support."
  :group 'languages)

(defcustom slime-cli-command "slime"
  "Path to the `slime` CLI executable."
  :type 'string
  :group 'slime)

(defvar slime-mode-syntax-table
  (let ((st (make-syntax-table)))
    (modify-syntax-entry ?/ ". 124b" st)
    (modify-syntax-entry ?* ". 23n" st)
    (modify-syntax-entry ?\n "> b" st)
    (modify-syntax-entry ?_ "w" st)
    (modify-syntax-entry ?\" "\"" st)
    st)
  "Syntax table for `slime-mode'.")

(defvar slime-font-lock-keywords
  (let ((kws '("assert" "break" "capability" "const" "continue" "else" "enum"
               "extern" "false" "fn" "for" "if" "impl" "in" "let" "loop"
               "match" "mod" "mut" "pub" "return" "self" "Self" "struct"
               "take" "test" "trait" "true" "type" "use" "uses" "where"
               "while" "with")))
    `((,(regexp-opt kws 'symbols) . font-lock-keyword-face)
      ("@!?[A-Za-z_][A-Za-z0-9_]*" . font-lock-preprocessor-face)
      ("\\bfn\\s-+\\([A-Za-z_][A-Za-z0-9_]*\\)" 1 font-lock-function-name-face)))
  "Highlighting rules for `slime-mode'.")

;;;###autoload
(define-derived-mode slime-mode prog-mode "Slime"
  "Major mode for editing Slime source files."
  :syntax-table slime-mode-syntax-table
  (setq-local font-lock-defaults '(slime-font-lock-keywords))
  (setq-local comment-start "// ")
  (setq-local comment-end "")
  (setq-local indent-tabs-mode nil)
  (setq-local tab-width 4))

;;;###autoload
(add-to-list 'auto-mode-alist '("\\.slime\\'" . slime-mode))

(with-eval-after-load 'eglot
  (add-to-list 'eglot-server-programs `(slime-mode . (,slime-cli-command "lsp"))))

(defun slime--exec-lsp-command (command &rest args)
  "Run a `slime lsp` workspace command via Eglot."
  (if (and (featurep 'eglot) (eglot-current-server))
      (eglot-execute-command (eglot-current-server) command (vconcat args))
    (user-error "Start Eglot (`M-x eglot`) in this Slime buffer first")))

(defun slime-format-buffer ()
  "Format the current buffer using canonical `slime fmt`."
  (interactive)
  (if (and (featurep 'eglot) (eglot-current-server))
      (eglot-format-buffer)
    (let ((file (buffer-file-name)))
      (unless file (user-error "Save the buffer first"))
      (call-process slime-cli-command nil "*slime-fmt*" t "fmt" file)
      (revert-buffer t t t))))

(defun slime-lint-file ()
  "Run Slime lints on the current file."
  (interactive)
  (let ((file (buffer-file-name)))
    (unless file (user-error "Save the buffer first"))
    (with-output-to-temp-buffer "*slime-lint*"
      (call-process slime-cli-command nil "*slime-lint*" t "lint" file))))

(defun slime-explain-type ()
  "Show inferred type explanation at point."
  (interactive)
  (message "%S" (slime--exec-lsp-command "slime.explainType" (eglot--path-to-uri (buffer-file-name)) (eglot--pos-to-lsp-position))))

(defun slime-organize-imports ()
  "Organize imports via `slime lsp`."
  (interactive)
  (slime--exec-lsp-command "slime.organizeImports" (eglot--path-to-uri (buffer-file-name))))

(defun slime-add-match-arms ()
  "Generate missing match arms at point via `slime lsp`."
  (interactive)
  (slime--exec-lsp-command "slime.addMatchArms" (eglot--path-to-uri (buffer-file-name)) (eglot--pos-to-lsp-position)))

(defun slime-extract-function (name)
  "Extract the active region into a new function NAME via `slime lsp`."
  (interactive "sNew function name: ")
  (slime--exec-lsp-command
   "slime.extractFunction"
   (eglot--path-to-uri (buffer-file-name))
   (eglot--pos-to-lsp-position (region-beginning))
   (eglot--pos-to-lsp-position (region-end))
   name))

(defun slime-inline-at-point ()
  "Inline local variable or function at point via `slime lsp`."
  (interactive)
  (slime--exec-lsp-command "slime.inline" (eglot--path-to-uri (buffer-file-name)) (eglot--pos-to-lsp-position)))

(defun slime-test-explorer ()
  "Query test explorer metadata via `slime lsp`."
  (interactive)
  (message "%S" (slime--exec-lsp-command "slime.testExplorer" (eglot--path-to-uri (buffer-file-name)))))

(defun slime-profile-file ()
  "Show static profiler summary via `slime lsp`."
  (interactive)
  (message "%S" (slime--exec-lsp-command "slime.profileFunction" (eglot--path-to-uri (buffer-file-name)))))

(defun slime-debug-config ()
  "Return DAP launch configuration (`slime dap --live`)."
  (interactive)
  (message "%S" (slime--exec-lsp-command "slime.debugSession" (eglot--path-to-uri (buffer-file-name)))))

(provide 'slime-mode)
;;; slime-mode.el ends here
