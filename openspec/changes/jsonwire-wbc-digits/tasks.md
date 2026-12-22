## 1. Local source

- [x] 1.1 Reproduce the WBC failure in a private source-import program.
- [x] 1.2 Add boundary and rejection tests and move the method call out of the loop guard.
- [x] 1.3 Verify the source with strict checking, VM, native and executable WBC.

## 2. Compiler integration

- [x] 2.1 Confirm the isolated compiler candidate emits complete WBC for the consumer that previously missed `Scanner.digits`. See [local evidence](design.md).
- [ ] 2.2 Record the coordinated Release's `wang task test-builtin` result and direct `import jsonwire;` executable WBC replay on that same compiler.
