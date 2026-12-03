# Stands in for the core. Says hello, answers open_workspace with no projects, then exits
# with status 1 after FAKE_CORE_LIFE seconds.
use strict;
use IO::Socket::UNIX;

my $s = IO::Socket::UNIX->new(Peer => $ENV{BEAMARIUM_SOCKET}) or die "connect: $!";
sub send_frame { my $body = shift; print $s pack("N", length $body), $body; $s->flush; }

send_frame(qq({"os_pid":$$,"type":"hello"}));
read($s, my $len, 4) == 4 or exit 1;
read($s, my $body, unpack("N", $len));
my ($id) = $body =~ /"id":(\d+)/;
send_frame(qq({"id":$id,"projects":[],"root":"/w","type":"workspace"}));
select(undef, undef, undef, $ENV{FAKE_CORE_LIFE});
exit 1;
