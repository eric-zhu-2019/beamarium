# The pin tests need mise and an Erlang that mise installed. CI has neither, so it runs the
# PATH fallback tests only.
mise_erlang? =
  System.find_executable("mise") != nil and
    match?({out, 0} when out != "\n", System.cmd("mise", ["latest", "--installed", "erlang"]))

ExUnit.start(exclude: if(mise_erlang?, do: [], else: [:mise]))
