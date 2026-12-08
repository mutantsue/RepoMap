from app.service import UserService


def login(name):
    return UserService().authenticate(name)
