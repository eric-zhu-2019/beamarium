{:ok, pid} = Toy.Counter.start_link([])
src = File.read!("lib/counter.ex")
File.write!("lib/counter.ex", String.replace(src, ", n + 1}, n + 1}", " n + 1}, n + 1}"))
IEx.Helpers.recompile()
IO.inspect {:alive_after_failed_compile, Process.alive?(pid), :code.is_loaded(Toy.Counter), File.exists?("_build/dev/lib/toy/ebin/Elixir.Toy.Counter.beam")}
File.write!("lib/counter.ex", src)
