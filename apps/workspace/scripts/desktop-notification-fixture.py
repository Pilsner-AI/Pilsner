"""Minimal freedesktop notification service for a private test session bus."""
import json

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib


INTERFACE = 'org.freedesktop.Notifications'


class Notifications(dbus.service.Object):
    serial = 0

    @dbus.service.method(INTERFACE, in_signature='', out_signature='ssss')
    def GetServerInformation(self):
        return 'Pilsner fixture', 'Pilsner', '1', '1.2'

    @dbus.service.method(INTERFACE, in_signature='', out_signature='as')
    def GetCapabilities(self):
        return ['actions', 'body', 'sound']

    @dbus.service.method(INTERFACE, in_signature='susssasa{sv}i', out_signature='u')
    def Notify(self, app, replace_id, icon, title, body, actions, hints, timeout):
        self.serial += 1
        print(json.dumps(dict(id=self.serial, title=str(title), body=str(body),
                              actions=list(actions), hints=list(hints))), flush=True)
        return self.serial

    @dbus.service.method(INTERFACE, in_signature='u', out_signature='')
    def CloseNotification(self, notification_id):
        self.NotificationClosed(notification_id, 3)

    @dbus.service.signal(INTERFACE, signature='uu')
    def NotificationClosed(self, notification_id, reason):
        pass

    @dbus.service.signal(INTERFACE, signature='us')
    def ActionInvoked(self, notification_id, action):
        pass

    @dbus.service.method('app.pilsner.Fixture', in_signature='u', out_signature='')
    def Click(self, notification_id):
        self.ActionInvoked(notification_id, 'default')
        self.NotificationClosed(notification_id, 2)


DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
service = Notifications(dbus.service.BusName(INTERFACE, bus=bus), '/org/freedesktop/Notifications')
print('{"ready":true}', flush=True)
GLib.MainLoop().run()
