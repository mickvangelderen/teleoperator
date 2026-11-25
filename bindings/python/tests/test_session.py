"""Exercise the installed platform wheel. Run with python -m unittest discover."""
import unittest
from teleoperator import (Binding, Capabilities, Channel, Client, Descriptor, Joint, ProtocolError,
                          Request, Server, Timing)


ORIGIN = (1 << 62) + 17


def body_catalog():
    poses = tuple(Descriptor(f"joint/{i}", 10, (10,), spaces=(1,)) for i in range(70))
    counter = Descriptor("press-count", 3, (5,))
    joints = tuple(Joint(max(0, i - 1), i, i) for i in range(70))
    return Capabilities((90.0,), poses + (counter,), (joints,))


def body_request():
    poses = tuple(Binding(i, 10, 1) for i in range(70))
    return Request(12, 0, Channel.UNRELIABLE, Timing(10_000_000, 0, 123), (poses, (Binding(70, 5),)), 3)


def transmit(sender, receiver, sent, received, **receive_options):
    packet = sender.prepare(sent)
    if packet is None:
        return False
    sender.submitted(packet.token, True)
    receiver.receive(packet.channel, packet.data, received, **receive_options)
    return True


def connect(client, server):
    client.start()
    assert transmit(client, server, 0, ORIGIN)
    assert transmit(server, client, ORIGIN, 11)
    assert transmit(server, client, ORIGIN, 12)
    return client.poll()


class WheelTests(unittest.TestCase):
    def test_native_roles_trace_70_joints_and_retained_prediction(self):
        caps = body_catalog()
        req = body_request()
        with Client() as client, Server(caps) as server:
            self.assertEqual(connect(client, server)[-1].capabilities, caps)
            client.subscribe(req)
            self.assertTrue(transmit(client, server, 13, ORIGIN + 13))
            self.assertEqual(server.poll()[-1].request, req)
            self.assertTrue(transmit(server, client, ORIGIN + 14, 14))
            self.assertEqual(client.poll()[-1].kind, "accepted")
            accepted = ORIGIN + 13
            server_time = accepted + (-accepted % req.timing.interval)
            self.assertEqual(server.next_deadline(), server_time)
            self.assertEqual(server.requested_target(req.id, accepted), server_time + req.timing.prediction_offset)
            self.assertIsNone(server.prepare(server_time - 1))
            poses = tuple((float(i), 0., 0., 0., 0., 0., 1.) for i in range(70))
            counter = (1 << 64) - 1
            server.observe(req.id, 0, server_time, None, (poses, (counter,)))
            self.assertTrue(transmit(server, client, server_time + 10, 120))
            event = client.poll()[0]
            self.assertEqual(event.kind, "publication")
            self.assertEqual(event.bundles[0].values, poses)
            self.assertEqual(event.bundles[0].acquired_at, server_time)
            self.assertIsNone(event.bundles[0].sample_lag(server_time))
            self.assertEqual(event.bundles[1].values, (counter,))
            self.assertTrue(transmit(client, server, 121, server_time + 20))
            target = server_time + 12_000_000
            server.observe(req.id, 1, server_time + 10_000_000, target, (poses, (counter,)))
            self.assertTrue(transmit(server, client, server_time + 10_000_000, 10_000_120))
            self.assertEqual(len(client.poll()[0].bundles), 1)
            client.select(req.id, target)
            selected = client.poll()[0].bundles
            self.assertEqual(selected[0].predicted_for, target)
            self.assertEqual(selected[0].sample_lag(target - 5), -5)
            self.assertEqual(selected[0].sample_lag(target + 5), 5)
            self.assertEqual(selected[1].acquired_at, server_time)
            self.assertIsNone(selected[1].predicted_for)
            client.update_schedule(req.id, Timing(10_000_000, 7, 200))
            self.assertTrue(transmit(client, server, 11_000_000, server_time + 11_000_000))
            self.assertEqual(server.poll()[-1].request.timing.phase, 7)
            client.unsubscribe(req.id)
            self.assertTrue(transmit(client, server, 11_000_010, server_time + 11_000_010))
            self.assertTrue(transmit(server, client, server_time + 11_000_020, 11_000_020))
            self.assertEqual(client.poll()[0].kind, "ended")
        self.assertEqual(event.bundles[0].values, poses)
        client.close()
        with self.assertRaises(ProtocolError):
            client.prepare(0)

    def test_capture_boundaries_negative_offset_and_receive_precision(self):
        with Client(1_000, 1) as client, Server(Capabilities((60.,), ())) as server:
            connect(client, server)
            client.tick(ORIGIN)
            self.assertEqual(client.next_send_size(), (Channel.UNRELIABLE, 5))
            failed = client.prepare(ORIGIN + 50)
            client.submitted(failed.token, False)
            client.probe()
            self.assertTrue(transmit(client, server, ORIGIN + 100_000_000, 106_000_000))
            self.assertTrue(transmit(server, client, 106_200_000, ORIGIN + 112_200_000))
            event = client.poll()[0]
            self.assertEqual(event.clock_update, "aligned")
            self.assertEqual(event.estimate.offset_ns, -ORIGIN)
            self.assertEqual(event.delay_ns, 12_000_000)
            self.assertEqual(client.clock(ORIGIN + 112_200_000), event.estimate)
            for invalid in [-1, (1 << 64) - 1, 1 << 64, 1.0, True]:
                with self.assertRaises(ValueError):
                    client.tick(invalid)
            with self.assertRaises(ProtocolError):
                client.submitted(0, True)

    def test_capacity_ends_the_session_and_reports_a_positive_retry_delay(self):
        with Client() as client, Server(body_catalog()) as server:
            connect(client, server)
            server.at_capacity()
            self.assertTrue(transmit(server, client, ORIGIN + 13, 13))
            [notice] = client.poll()
            self.assertEqual(notice.kind, "at_capacity")
            self.assertGreater(notice.retry_after_ns, 0)
            self.assertEqual(server.poll()[0].kind, "closed")
            self.assertIsNone(client.next_send_size())
            with self.assertRaises(ProtocolError):
                client.start()

    def test_source_admission_rejects_an_unavailable_layout(self):
        with Client() as client, Server(body_catalog()) as server:
            connect(client, server)
            req = body_request()
            client.subscribe(req)
            seen = []

            def admit(request):
                seen.append(request)
                return "sensor busy"

            self.assertTrue(transmit(client, server, 13, ORIGIN + 13, admit=admit))
            self.assertEqual(seen, [req])
            self.assertTrue(transmit(server, client, ORIGIN + 14, 14))
            self.assertEqual(client.poll()[-1].reason, "sensor busy")
