import Lake
open Lake DSL

package slimeOwnership where

@[default_target]
lean_lib Ownership where

lean_exe «slime-ownership-checker» where
  root := `Main
