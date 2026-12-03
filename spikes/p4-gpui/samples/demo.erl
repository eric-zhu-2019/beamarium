%% Erlang sample for the Elide prototype.
-module(demo).
-export([start/0, loop/1]).
-record(state, {count = 0 :: integer(), name = "demo"}).

start() ->
    Pid = spawn(?MODULE, loop, [#state{}]),
    register(demo, Pid),
    {ok, Pid}.

loop(#state{count = N} = S) ->
    receive
        {inc, From} when is_pid(From) ->
            From ! {ok, N + 1},
            loop(S#state{count = N + 1});
        stop -> ok;
        _Other -> loop(S)
    after 5000 ->
        io:format("idle ~p~n", [N]),
        loop(S)
    end.
